//! The look-alike judgement on a removed line and its added pair (lane TUI-W row 5; Vesper's
//! answers 1 to 3, binding).
//!
//! Three results: the pair paints alike (the existing look-alike note), it differs (no note), or
//! it is undecided (a note of the cockpit's own saying why). In this order:
//!
//! 1. **The base's reading first** ([`super::base_reading`]: the released streamed reading, the
//!    floor, and the first declared model, unicode-width 0.2.3's normal width). Its "alike" gives
//!    the note at once; it is never cut by the budget below.
//! 2. **The quick proof**: only after the base said "differ", and only on the base's own witness
//!    (display-safe printable ASCII through the byte after the first difference, inside the
//!    compared cells): one cell in every declared model, a glyph against another cell, so every
//!    model differs; a completed decision.
//! 3. **The added budget**: a counter admits the added readings' work before either runs (the
//!    bytes the CJK reading reads after `display_safe` and tab expansion, the cells the renderer's
//!    reading draws) and stops once it passes what the pair or the frame has left. A pair whose
//!    added readings would pass [`PAIR_ADDED_BUDGET`] is undecided; once the frame's
//!    [`FRAME_ADDED_BUDGET`] (the base's source bytes counted) would be passed, that pair and every
//!    later one get only the base's reading and the frame shows one summary.
//! 4. **The second model**: unicode-width's CJK reading ([`cjk_width`]), a string reading as the
//!    base's. Alike: the note.
//! 5. **The third model, the renderer's own**: the pair's rows built by the pane's own builders and
//!    drawn by the renderer into a scratch buffer a batch at a time, every column of each side's
//!    text cells compared ([`Unit`]). Alike: the note; cells not where the builder put them:
//!    undecided.
//! 6. A keycap, an emoji modifier or a regional indicator that no model found alike: undecided
//!    (no declared model gives such a sequence a reliable width).
//!
//! The thread memo and the document cache can retain `Alike`, `Differ` and width uncertainty across
//! frames. Geometry uncertainty, budget refusals and skipped comparisons stay in the current frame.

use super::kept::{Limits, Tables};
use super::{
    Col, RowOptions, base_reading, chunk_count, inline_row, inline_row_chunk, inline_text_cells,
    inline_text_width, needs_escaping, reads_alike, side_row, side_text_cells, side_text_width,
    side_wrapped_row,
};
use crate::cells::{DrawnChunks, displayed_len, drawn_rows_at_most, row_text};
use crate::theme::Palette;
use deep_diff_forge_core::{PatchLine, display_safe};
use deep_diff_forge_projection::expand_tabs;
use deep_diff_forge_syntax::Language;
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Widget};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use unicode_width::UnicodeWidthStr;

/// The cockpit's look-alike note, for every alike answer, the base reading's too (lane TUI-W fix
/// round, row 4; Astra's report, A-H1, verbatim; Vesper: as written). The layout printers keep
/// their own (`projection::RENDERS_ALIKE`): the CJK reading can find two rows alike that the
/// renderer shows different, so the cockpit's note says what each reading found, not that the
/// rows are shown alike.
pub(crate) const COCKPIT_ALIKE: &str =
    "\\ different bytes look alike under at least one width model for this view";
/// Undecided: the drawn cells were not where the cockpit's builders put them (lane TUI-W fix round,
/// row 6; Astra's report, A-M1, verbatim; Vesper's answer 4: as written). The string readings
/// ran before the renderer's reading failed, so the note says the judgement is undecided, not
/// that no comparison was made.
pub(super) const UNDECIDED_GEOMETRY: &str =
    "\\ look-alike judgement undecided because drawn-cell geometry was inconsistent";
/// Undecided: a sequence no declared model gives a reliable width, after the three readings
/// differed (lane TUI-W fix round, row 6; Astra's report, A-M1, verbatim; Vesper's answer 4: as
/// written).
pub(super) const UNDECIDED_WIDTH: &str = "\\ look-alike judgement undecided because terminal cell width may differ from the renderer's model";
/// Undecided: the pair's added readings would pass its budget (Vesper, answer 3, verbatim).
pub(super) const UNDECIDED_BUDGET: &str = "\\ cockpit did not compare this pair under every declared width model: comparison budget exceeded";
/// The frame's one summary once its added budget is spent (Vesper, answer 3, verbatim).
pub(super) const FRAME_SUMMARY: &str = "\\ cockpit did not run every added width-model comparison in this frame: comparison budget exceeded; the released unicode-width reading still ran";

/// The declared models, in order, with the library versions and functions that define them: part
/// of every kept answer's identity.
pub(super) const MODEL_SET: &str = "unicode-width 0.2.3 UnicodeWidthStr::width (projection::cell_width); unicode-width 0.2.3 UnicodeWidthStr::width_cjk; ratatui-core 0.1.2 CellWidth (cells::grapheme_cells)";

/// The most added work one pair may take, in units: a byte the CJK reading reads, a cell the
/// renderer's reading draws. Four mebiunits: the largest pair of the lane's 7,715-patch corpus
/// takes 76,633 bytes, about 230,000 units at 100 columns.
pub(super) const PAIR_ADDED_BUDGET: usize = 4 << 20;

/// The most work one frame's judgements may take before the added readings stop, in the same
/// units, the base's bytes counted. 32 mebiunits: the corpus's largest frame (2,476 pairs,
/// 304,571 bytes) takes about 1.1 mebiunits.
pub(super) const FRAME_ADDED_BUDGET: usize = 32 << 20;

/// The skipped-pair count the frame summary shows is saturated here.
pub(super) const SKIPPED_SHOWN_AT_MOST: usize = 9999;

/// The judgement of one pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The pair paints alike under a declared model: the look-alike note.
    Alike,
    /// Every declared model completed and differs: no note.
    Differ,
    /// No model said alike and one could not complete: the cockpit's note why.
    Undecided(Why),
    /// The frame's added budget was spent: the base said "differ", the added readings did not run;
    /// no row of its own, the frame's summary instead.
    Skipped,
}

/// Why a pair is undecided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    Geometry,
    Width,
    Budget,
}

impl Verdict {
    /// The note row a verdict gives, if any.
    pub(crate) fn note(self) -> Option<&'static str> {
        match self {
            Self::Alike => Some(COCKPIT_ALIKE),
            Self::Undecided(Why::Geometry) => Some(UNDECIDED_GEOMETRY),
            Self::Undecided(Why::Width) => Some(UNDECIDED_WIDTH),
            Self::Undecided(Why::Budget) => Some(UNDECIDED_BUDGET),
            Self::Differ | Self::Skipped => None,
        }
    }
}

/// The geometry a pair is judged in.
#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Inline(RowOptions),
    Side(Col, bool),
}

impl Mode {
    /// The text cells a row paints and whether rows wrap.
    fn painted(self) -> (usize, bool) {
        match self {
            Self::Inline(options) => (inline_text_cells(options), options.wrap_lines),
            Self::Side(col, wrap) => (side_text_cells(col), wrap),
        }
    }

    /// Everything of the geometry a drawn cell depends on, for the memo's identity.
    fn key(self) -> (bool, usize, usize, usize, bool) {
        match self {
            Self::Inline(o) => (
                false,
                o.width,
                o.inline_num(),
                inline_text_cells(o),
                o.wrap_lines,
            ),
            Self::Side(col, wrap) => (true, col.cells, col.num, side_text_cells(col), wrap),
        }
    }
}

/// The budgets in force (a test may lower them).
fn budgets() -> (usize, usize) {
    #[cfg(test)]
    if let Some(budgets) = TEST_BUDGETS.with(std::cell::Cell::get) {
        return budgets;
    }
    (PAIR_ADDED_BUDGET, FRAME_ADDED_BUDGET)
}

#[cfg(test)]
thread_local! {
    /// Budgets a test sets for this thread.
    pub(super) static TEST_BUDGETS: std::cell::Cell<Option<(usize, usize)>> =
        const { std::cell::Cell::new(None) };
}

/// One frame's judgements: made once, by the frame's count walk, in document order; read again by
/// its window walk. It carries the frame's added-work account.
#[derive(Default)]
pub(crate) struct FrameJudge {
    spent: usize,
    exhausted: bool,
    skipped: usize,
    decided: HashMap<(usize, usize), Verdict>,
    /// The document and geometry used for cross-frame lookup.
    document: Option<Document>,
}

/// A frame's document: its review's identity and the frame geometry every pair's mode is made
/// from (the pane's width, the layout, wrap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Document {
    pub(crate) id: u64,
    pub(crate) width: usize,
    pub(crate) side: bool,
    pub(crate) wrap: bool,
}

impl FrameJudge {
    /// Start a frame for this document: another review's retained results are dropped first.
    /// Reuse retained results for matching geometry and palette, and store eligible results up
    /// to the limits of the kept answers.
    pub(crate) fn of(document: Document) -> Self {
        // The one door: another review's kept answers go before this frame asks or keeps
        // anything (Vesper's answer 0).
        Kept::begin(document);
        Self {
            document: Some(document),
            ..Self::default()
        }
    }

    /// The judgement of `old` against its pair `new`.
    pub(crate) fn judge(
        &mut self,
        old: &PatchLine,
        new: &PatchLine,
        lang: Language,
        palette: &Palette,
        mode: Mode,
    ) -> Verdict {
        self.judge_using((old, new), lang, palette, mode, Readings::RELEASED)
    }

    /// [`Self::judge`] with the readings given, so a test can give others; the product passes the
    /// real ones ([`Readings::RELEASED`]).
    fn judge_using(
        &mut self,
        (old, new): (&PatchLine, &PatchLine),
        lang: Language,
        palette: &Palette,
        mode: Mode,
        readings: Readings,
    ) -> Verdict {
        // Equal stored texts return Differ (no look-alike warning) before any reading, budget or
        // count. Claim the table as the old insertion did, without storing the pair.
        #[cfg(test)]
        let before = PATHS_OF_079836DD.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let before = false;
        if !before && (std::ptr::eq(old, new) || old.text == new.text) {
            if let Some(doc) = self.document {
                Kept::claim(doc, palette);
            }
            return Verdict::Differ;
        }
        let key = (
            std::ptr::from_ref(old) as usize,
            std::ptr::from_ref(new) as usize,
        );
        if let Some(verdict) = self.decided.get(&key) {
            return *verdict;
        }
        if let Some(verdict) = self.document.and_then(|doc| Kept::get(doc, palette, key)) {
            self.decided.insert(key, verdict);
            return verdict;
        }
        let verdict = self.judge_with((old, new), lang, palette, mode, readings);
        self.decided.insert(key, verdict);
        if let (Some(doc), Some(stable)) = (self.document, StableVerdict::of(verdict)) {
            Kept::keep(doc, palette, key, stable);
        }
        verdict
    }

    /// The pairs this frame gave only the released reading, saturated at
    /// [`SKIPPED_SHOWN_AT_MOST`], when its added budget was spent.
    pub(crate) fn skipped_when_spent(&self) -> Option<usize> {
        self.exhausted.then_some(self.skipped)
    }

    /// The frame's long summary text, when its added budget was spent.
    #[cfg(test)]
    pub(crate) fn summary(&self) -> Option<String> {
        self.skipped_when_spent().map(long_summary)
    }

    /// Equal texts return `Differ` directly. Otherwise consult the memo, then decide a miss and
    /// offer any stable result to the memo.
    fn judge_with(
        &mut self,
        (old, new): (&PatchLine, &PatchLine),
        lang: Language,
        palette: &Palette,
        mode: Mode,
        readings: Readings,
    ) -> Verdict {
        if old.text == new.text {
            return Verdict::Differ;
        }
        // Look up borrowed texts before budget admission. A hit spends no comparison budget and
        // adds no skipped pair. On a stable miss, copy the texts to build the memo key.
        let probe = Probe {
            old: &old.text,
            new: &new.text,
            lang: std::mem::discriminant(&lang),
            mode: mode.key(),
        };
        if let Some(kept) = Memo::get(palette, &probe) {
            return kept;
        }
        let verdict = self.decide((old, new), lang, palette, mode, readings);
        if let Some(stable) = StableVerdict::of(verdict) {
            Memo::keep(
                palette,
                Identity::of(&old.text, &new.text, lang, mode),
                stable,
            );
        }
        verdict
    }

    /// The readings, in order, for a pair the memo holds no answer for.
    fn decide(
        &mut self,
        (old, new): (&PatchLine, &PatchLine),
        lang: Language,
        palette: &Palette,
        mode: Mode,
        readings: Readings,
    ) -> Verdict {
        let (painted, wrap) = mode.painted();
        // 1. The base's reading, to its end: the floor.
        let base = (readings.base)(&old.text, &new.text, painted, wrap);
        self.spent = self.spent.saturating_add(old.text.len() + new.text.len());
        if base.alike {
            return Verdict::Alike;
        }
        // 2. The quick proof, on the base's witness.
        if (readings.quick)(&old.text, &new.text, base, painted, wrap) {
            return Verdict::Differ;
        }
        // 3. The added budget, admitted by a counter that stops once a limit is passed.
        if self.exhausted {
            self.skipped = (self.skipped + 1).min(SKIPPED_SHOWN_AT_MOST);
            return Verdict::Skipped;
        }
        let (pair_budget, frame_budget) = budgets();
        let frame_left = frame_budget.saturating_sub(self.spent);
        let most = pair_budget.min(frame_left);
        let cost = admitted_cost((old, new), mode, most);
        if cost > most {
            if cost > pair_budget {
                return Verdict::Undecided(Why::Budget);
            }
            self.exhausted = true;
            self.skipped = (self.skipped + 1).min(SKIPPED_SHOWN_AT_MOST);
            return Verdict::Skipped;
        }
        self.spent += cost;
        #[cfg(test)]
        ADDED_RAN.with(|ran| ran.set(ran.get() + 1));
        // 4. unicode-width's CJK reading.
        if painted > 0 && reads_alike(&old.text, &new.text, painted, wrap, cjk_width) {
            return Verdict::Alike;
        }
        // 5. The renderer's model, from its own buffer.
        match (readings.drawn)((old, new), lang, palette, mode) {
            Drawn::Alike => return Verdict::Alike,
            Drawn::Broken => return Verdict::Undecided(Why::Geometry),
            Drawn::Differ => {}
        }
        // 6. A sequence no model gives a reliable width: reached only here, after the admission
        // and both added readings completed and the renderer's said "differ" (Vesper's answer 5,
        // condition 2).
        if uncovered(&old.text) || uncovered(&new.text) {
            return Verdict::Undecided(Why::Width);
        }
        Verdict::Differ
    }
}

/// A stable completed answer: the only results the memo and a document's kept answers hold (lane
/// TUI-W2; Vesper's answer 5, condition 1). Alike, differ, and a width's undecided result (all
/// three readings completed and differed, the renderer's geometry was sound, and a sequence no
/// declared model gives a reliable width remains: a function of the pair and its view, not of
/// any budget or frame order). Geometry uncertainty, budget refusals and skipped comparisons are
/// excluded from both cross-frame stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StableVerdict {
    Alike,
    Differ,
    Width,
}

impl StableVerdict {
    /// The stable completed answer `verdict` is, if it is one. Every result is named: a new one
    /// is kept only by a change here.
    fn of(verdict: Verdict) -> Option<Self> {
        match verdict {
            Verdict::Alike => Some(Self::Alike),
            Verdict::Differ => Some(Self::Differ),
            Verdict::Undecided(Why::Width) => Some(Self::Width),
            Verdict::Undecided(Why::Geometry | Why::Budget) | Verdict::Skipped => None,
        }
    }

    /// The verdict a kept answer gives: its own note with it ([`Verdict::note`]).
    fn verdict(self) -> Verdict {
        match self {
            Self::Alike => Verdict::Alike,
            Self::Differ => Verdict::Differ,
            Self::Width => Verdict::Undecided(Why::Width),
        }
    }
}

/// The long frame warning (Vesper's answer 3, step 4) with its count: exact below
/// [`SKIPPED_SHOWN_AT_MOST`], "9999 or more" from it on.
pub(crate) fn long_summary(skipped: usize) -> String {
    let count = if skipped >= SKIPPED_SHOWN_AT_MOST {
        format!("{SKIPPED_SHOWN_AT_MOST} or more")
    } else {
        skipped.to_string()
    };
    format!("{FRAME_SUMMARY} (pairs given only the released reading: {count})")
}

/// The compact footer's first row (Vesper's answer 4, §3, verbatim).
pub(crate) const COMPACT_HEAD: &str = "Width budget reached";
/// The compact footer's second row, before its count (Vesper's answer 4, §3, verbatim).
pub(crate) const COMPACT_COUNT: &str = "Base-only pairs: ";
/// The resize state where at least 18 columns are left (Vesper's answer 4, §3, verbatim).
pub(crate) const RESIZE_LONG: &str = "Resize pane (22x3)";
/// The resize state in fewer columns (Vesper's answer 4, §3, verbatim).
pub(crate) const RESIZE_SHORT: &str = "RESIZE";
/// The smallest inner pane, in columns and rows, that shows a document row and the compact
/// footer (Vesper's answer 4, §3).
pub(crate) const FOOTER_MIN: (usize, usize) = (22, 3);

/// The compact footer's two rows: the count exact from 1 to 9998, `9999+` (9999 or more) from
/// [`SKIPPED_SHOWN_AT_MOST`] on.
pub(crate) fn compact_summary(skipped: usize) -> Vec<String> {
    let count = if skipped >= SKIPPED_SHOWN_AT_MOST {
        format!("{SKIPPED_SHOWN_AT_MOST}+")
    } else {
        skipped.to_string()
    };
    vec![COMPACT_HEAD.to_string(), format!("{COMPACT_COUNT}{count}")]
}

/// The readings of [`FrameJudge::judge_with`].
#[derive(Clone, Copy)]
struct Readings {
    base: fn(&str, &str, usize, bool) -> super::BaseAnswer,
    quick: fn(&str, &str, super::BaseAnswer, usize, bool) -> bool,
    drawn: fn((&PatchLine, &PatchLine), Language, &Palette, Mode) -> Drawn,
}

impl Readings {
    /// The product's readings.
    const RELEASED: Self = Self {
        base: base_reading,
        quick: quick_proof,
        drawn: drawn_reading,
    };
}

/// unicode-width 0.2.3's CJK reading of a grapheme: East-Asian ambiguous characters two cells,
/// U+FF9E and U+FF9F as the crate reads them.
pub(super) fn cjk_width(grapheme: &str) -> usize {
    UnicodeWidthStr::width_cjk(grapheme)
}

/// The quick proof: the base's quick "no" answered (its witness `at`: printable ASCII through the
/// first difference, a glyph on at least one side, inside the compared cells when rows do not
/// wrap, some cell to compare at all), and the byte after the difference is printable ASCII or the
/// line's end on both sides, so no mark joins the differing character. That cell then holds one
/// display-safe ASCII character on each side, one cell wide in every declared model, at the same
/// column of the same row in each (the prefix is the same ASCII), a glyph against another glyph
/// or a blank: the rows differ in every model, wrapped or cut, inline or side by side.
fn quick_proof(old: &str, new: &str, base: super::BaseAnswer, painted: usize, wrap: bool) -> bool {
    let Some(at) = base.witness else {
        return false;
    };
    let ends_or_printable = |line: &str| {
        line.as_bytes()
            .get(at + 1)
            .is_none_or(|c| (0x20..0x7f).contains(c))
    };
    painted > 0 && (wrap || at < painted) && ends_or_printable(old) && ends_or_printable(new)
}

/// Whether displayed text holds a sequence no declared model gives a reliable width: a keycap, an
/// emoji modifier, a regional indicator.
fn uncovered(text: &str) -> bool {
    display_safe(text).chars().any(|c| {
        c == '\u{20E3}'
            || ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
            || ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
    })
}

/// The added readings' work for a pair, decided before either runs and counted only until it
/// passes `most` (lane TUI-W fix round, row 1; Vesper's report, M1): the bytes the CJK reading
/// reads (both lines after `display_safe` and tab expansion, [`displayed_len`]), then the cells the
/// renderer's reading draws (its rows, each the drawn row's width). Exact up to `most`; past it,
/// `most + 1`. The count reads each line's characters once, stops at the first that passes `most`,
/// and builds no row text: a wrapped line's rows are counted from its display-safe text (built only
/// once its bytes are admitted) and stop where the cells pass `most`.
fn admitted_cost((old, new): (&PatchLine, &PatchLine), mode: Mode, most: usize) -> usize {
    let over = most.saturating_add(1);
    let mut spent = 0_usize;
    for c in old.text.chars().chain(new.text.chars()) {
        #[cfg(test)]
        ADMIT_CHARS.with(|read| read.set(read.get() + 1));
        spent += displayed_len(c);
        if spent > most {
            return over;
        }
    }
    // The rows of a line, at most `rows_left`, or past it.
    let rows_of = |line: &PatchLine, width: usize, wraps: bool, rows_left: usize| {
        if wraps {
            drawn_rows_at_most(&display_safe(&line.text), width, rows_left)
        } else {
            1
        }
    };
    match mode {
        Mode::Inline(o) => {
            let wraps = o.wrap_lines && inline_text_cells(o) > 0;
            let (w, row_cells) = (inline_text_width(o), o.width.max(1));
            for line in [old, new] {
                let rows = rows_of(line, w, wraps, (most - spent) / row_cells);
                spent = spent.saturating_add(rows.saturating_mul(row_cells));
                if spent > most {
                    return over;
                }
            }
        }
        Mode::Side(col, wrap) => {
            let wraps = wrap && side_text_cells(col) > 0;
            let (w, row_cells) = (side_text_width(col), 2 * col.cells + 3);
            let rows_left = (most - spent) / row_cells;
            let rows = rows_of(old, w, wraps, rows_left);
            let rows = if rows > rows_left {
                rows
            } else {
                rows.max(rows_of(new, w, wraps, rows_left))
            };
            spent = spent.saturating_add(rows.saturating_mul(row_cells));
            if spent > most {
                return over;
            }
        }
    }
    spent
}

#[cfg(test)]
thread_local! {
    /// The source characters the admission read on this thread.
    pub(super) static ADMIT_CHARS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The pairs whose added readings were admitted to run on this thread.
    pub(super) static ADDED_RAN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The cells the renderer's reading drew on this thread.
    pub(super) static DRAWN_CELLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Set by a test: the paths lane TUI-W3 changed run as they were at commit `079836dd`, so
    /// the frames it draws can be compared with that commit's.
    pub(crate) static PATHS_OF_079836DD: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

// ===== the renderer's reading =====

/// The answer of the renderer's reading.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Drawn {
    Alike,
    Differ,
    /// A drawn row's marker or divider was not where the builder put it.
    Broken,
}

/// The most cells one scratch batch draws.
const BATCH_CELLS: usize = 1 << 16;

fn batch_rows(width: usize) -> usize {
    (BATCH_CELLS / width.max(1)).clamp(1, usize::from(u16::MAX))
}

/// `rows`, drawn as the pane draws its rows (one paragraph, unwrapped, left aligned), `width`
/// cells wide.
fn draw(rows: Vec<Line<'static>>, width: usize) -> Buffer {
    let area = Rect::new(
        0,
        0,
        u16::try_from(width).unwrap_or(u16::MAX),
        u16::try_from(rows.len()).unwrap_or(u16::MAX),
    );
    #[cfg(test)]
    DRAWN_CELLS.with(|cells| cells.set(cells.get() + area.area() as usize));
    let mut buf = Buffer::empty(area);
    Paragraph::new(rows).render(area, &mut buf);
    buf
}

/// What a column of a drawn row paints, as compared: a blank (its style, the foreground left out
/// unless a modifier paints it), a glyph, or the cell a wide glyph covers. The removed and the
/// added background are one ("polarity").
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Unit {
    Blank {
        polarity: bool,
        style: Style,
    },
    Glyph {
        symbol: String,
        polarity: bool,
        style: Style,
    },
    Covered,
}

/// Whether a drawn symbol paints only blank: nothing, spaces or space separators.
fn blank_symbol(symbol: &str) -> bool {
    symbol.chars().all(|c| {
        matches!(
            c,
            ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
                ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
        )
    })
}

/// The modifiers that paint a blank cell's foreground (Vesper, answer 3, §2).
const PAINTS_A_BLANK: Modifier = Modifier::REVERSED
    .union(Modifier::UNDERLINED)
    .union(Modifier::CROSSED_OUT);

/// The units of row `y` of `buf` in columns `cols`, each column read once: a wide symbol's covered
/// columns are its own (a wide blank's are blanks of its style, a wide glyph's [`Unit::Covered`]).
pub(super) fn units(buf: &Buffer, y: u16, cols: Range<usize>, palette: &Palette) -> Vec<Unit> {
    let mut out = Vec::with_capacity(cols.len());
    let mut cover: Option<(usize, Unit)> = None;
    for x in cols {
        if let Some((left, unit)) = cover.take() {
            out.push(unit.clone());
            if left > 1 {
                cover = Some((left - 1, unit));
            }
            continue;
        }
        let Ok(at) = u16::try_from(x) else {
            break;
        };
        let cell = &buf[(at, y)];
        let mut style = cell.style();
        let polarity = style.bg == Some(palette.added_bg) || style.bg == Some(palette.removed_bg);
        if polarity {
            style.bg = None;
        }
        let unit = if blank_symbol(cell.symbol()) {
            if !style.add_modifier.intersects(PAINTS_A_BLANK) {
                style.fg = None;
            }
            Unit::Blank { polarity, style }
        } else {
            Unit::Glyph {
                symbol: cell.symbol().to_string(),
                polarity,
                style,
            }
        };
        let width = usize::from(cell.cell_width()).max(1);
        if width > 1 {
            let covered = if matches!(unit, Unit::Blank { .. }) {
                unit.clone()
            } else {
                Unit::Covered
            };
            cover = Some((width - 1, covered));
        }
        out.push(unit);
    }
    out
}

/// The renderer's reading of a pair: the rows the pane builds, drawn, each side's text cells
/// compared column by column.
pub(super) fn drawn_reading(
    (old, new): (&PatchLine, &PatchLine),
    lang: Language,
    palette: &Palette,
    mode: Mode,
) -> Drawn {
    match mode {
        Mode::Inline(options) => drawn_inline((old, new), lang, palette, options),
        Mode::Side(col, wrap) => drawn_side((old, new), lang, palette, (col, wrap)),
    }
}

/// One inline line's rows as the pane builds them, made one at a time.
fn inline_line_rows<'t>(
    line: &'t PatchLine,
    expanded: &'t str,
    lang: Language,
    palette: &'t Palette,
    options: RowOptions,
) -> Box<dyn Iterator<Item = Line<'static>> + 't> {
    if !options.wrap_lines || inline_text_cells(options) == 0 {
        return Box::new(std::iter::once_with(move || {
            inline_row(line, lang, palette, options)
        }));
    }
    let escaped = needs_escaping(&line.text);
    Box::new(
        DrawnChunks::new(expanded, inline_text_width(options))
            .enumerate()
            .map(move |(index, chunk)| {
                inline_row_chunk(
                    line,
                    lang,
                    palette,
                    options,
                    &chunk,
                    (index > 0, escaped, false),
                )
            }),
    )
}

/// A line's row text where the rows wrap; none where they do not (an unwrapped row reads only the
/// start it shows).
fn wrapped_text(line: &PatchLine, wraps: bool) -> std::borrow::Cow<'_, str> {
    if wraps {
        row_text(&line.text)
    } else {
        std::borrow::Cow::Borrowed("")
    }
}

fn drawn_inline(
    (old, new): (&PatchLine, &PatchLine),
    lang: Language,
    palette: &Palette,
    options: RowOptions,
) -> Drawn {
    let width = options.width;
    let marker = 1 + 2 * (options.inline_num() + 1);
    let text = (marker + 2).min(width)..width;
    // The whole row texts only where the rows wrap; an unwrapped row reads the start it shows.
    let wraps = options.wrap_lines && inline_text_cells(options) > 0;
    let (old_safe, new_safe) = (wrapped_text(old, wraps), wrapped_text(new, wraps));
    let (old_text, new_text) = (expand_tabs(&old_safe), expand_tabs(&new_safe));
    let old_rows = inline_line_rows(old, &old_text, lang, palette, options);
    let new_rows = inline_line_rows(new, &new_text, lang, palette, options);
    compare_inline((old_rows, new_rows), palette, width, (marker, text))
}

/// Draws inline rows a batch at a time, the removed line's against the added line's, and
/// compares each row's text cells; each row's bar and marker must stand where the builder put
/// them.
fn compare_inline<'t>(
    (mut old_rows, mut new_rows): (
        Box<dyn Iterator<Item = Line<'static>> + 't>,
        Box<dyn Iterator<Item = Line<'static>> + 't>,
    ),
    palette: &Palette,
    width: usize,
    (marker, text): (usize, Range<usize>),
) -> Drawn {
    let batch = batch_rows(width);
    loop {
        let a: Vec<Line<'static>> = old_rows.by_ref().take(batch).collect();
        let b: Vec<Line<'static>> = new_rows.by_ref().take(batch).collect();
        if a.is_empty() && b.is_empty() {
            return Drawn::Alike;
        }
        if a.len() != b.len() {
            return Drawn::Differ;
        }
        let rows = a.len();
        let (a, b) = (draw(a, width), draw(b, width));
        for y in 0..u16::try_from(rows).unwrap_or(u16::MAX) {
            let placed = |buf: &Buffer, own: &str| {
                let at = |x: usize| u16::try_from(x).ok().map(|x| buf[(x, y)].symbol());
                at(0) == Some("▌") && matches!(at(marker), Some(s) if s == own || s == "↳")
            };
            if !placed(&a, "-") || !placed(&b, "+") {
                return Drawn::Broken;
            }
            if units(&a, y, text.clone(), palette) != units(&b, y, text.clone(), palette) {
                return Drawn::Differ;
            }
        }
    }
}

fn drawn_side(
    (old, new): (&PatchLine, &PatchLine),
    lang: Language,
    palette: &Palette,
    (col, wrap): (Col, bool),
) -> Drawn {
    let width = 2 * col.cells + 3;
    let left = (col.num + 4).min(col.cells)..col.cells;
    let right = (col.cells + 3 + col.num + 4).min(width)..width;
    if wrap && side_text_cells(col) > 0 {
        return drawn_side_wrapped((old, new), lang, palette, col);
    }
    let row = std::iter::once_with(move || side_row((Some(old), Some(new)), lang, palette, col));
    compare_side(
        Box::new(row),
        palette,
        (width, col.cells + 1),
        (left, right),
    )
}

fn drawn_side_wrapped(
    (old, new): (&PatchLine, &PatchLine),
    lang: Language,
    palette: &Palette,
    col: Col,
) -> Drawn {
    let width = 2 * col.cells + 3;
    let left = (col.num + 4).min(col.cells)..col.cells;
    let right = (col.cells + 3 + col.num + 4).min(width)..width;
    let text_width = side_text_width(col);
    let (old_safe, new_safe) = (row_text(&old.text), row_text(&new.text));
    let count = chunk_count(&old_safe, text_width).max(chunk_count(&new_safe, text_width));
    let (old_text, new_text) = (expand_tabs(&old_safe), expand_tabs(&new_safe));
    let mut old_pieces = DrawnChunks::new(&old_text, text_width);
    let mut new_pieces = DrawnChunks::new(&new_text, text_width);
    let escapes = (needs_escaping(&old.text), needs_escaping(&new.text));
    let rows = (0..count).map(move |k| {
        let (l, r) = (old_pieces.next(), new_pieces.next());
        side_wrapped_row(
            (Some(old), Some(new)),
            (k, l.as_deref(), r.as_deref()),
            escapes,
            lang,
            palette,
            col,
        )
    });
    compare_side(
        Box::new(rows),
        palette,
        (width, col.cells + 1),
        (left, right),
    )
}

/// Draws side-by-side rows a batch at a time and compares each row's left text cells with its
/// right ones; the divider must stand where the builder put it.
fn compare_side<'t>(
    mut rows: Box<dyn Iterator<Item = Line<'static>> + 't>,
    palette: &Palette,
    (width, divider): (usize, usize),
    (left, right): (Range<usize>, Range<usize>),
) -> Drawn {
    let batch = batch_rows(width);
    loop {
        let some: Vec<Line<'static>> = rows.by_ref().take(batch).collect();
        if some.is_empty() {
            return Drawn::Alike;
        }
        let count = some.len();
        let buf = draw(some, width);
        for y in 0..u16::try_from(count).unwrap_or(u16::MAX) {
            let at = |x: usize| u16::try_from(x).ok().map(|x| buf[(x, y)].symbol());
            if at(divider) != Some("│")
                || at(divider - 1) != Some(" ")
                || at(divider + 1) != Some(" ")
            {
                return Drawn::Broken;
            }
            if units(&buf, y, left.clone(), palette) != units(&buf, y, right.clone(), palette) {
                return Drawn::Differ;
            }
        }
    }
}

// ===== the memo =====

/// What a kept answer depends on.
#[derive(Clone)]
struct Identity {
    old: Box<str>,
    new: Box<str>,
    lang: std::mem::Discriminant<Language>,
    mode: ModeKey,
    models: &'static str,
}

/// A pair's geometry as [`Mode::key`] gives it.
type ModeKey = (bool, usize, usize, usize, bool);

impl Identity {
    fn of(old: &str, new: &str, lang: Language, mode: Mode) -> Self {
        Self {
            old: old.into(),
            new: new.into(),
            lang: std::mem::discriminant(&lang),
            mode: mode.key(),
            models: MODEL_SET,
        }
    }

    /// What keeping it costs: both texts and a fixed allowance for the key, hash and entry.
    fn cost(&self) -> usize {
        self.old.len() + self.new.len() + 128
    }
}

/// An identity with its texts borrowed, to look a kept answer up without copying them (lane
/// TUI-W fix round, row 3; the Claude reviewer's M2: every lookup copied both texts).
struct Probe<'t> {
    old: &'t str,
    new: &'t str,
    lang: std::mem::Discriminant<Language>,
    mode: ModeKey,
}

/// The parts an identity is hashed and compared by, owned or borrowed alike.
trait Key {
    fn parts(
        &self,
    ) -> (
        &str,
        &str,
        std::mem::Discriminant<Language>,
        ModeKey,
        &'static str,
    );
}

impl Key for Identity {
    fn parts(
        &self,
    ) -> (
        &str,
        &str,
        std::mem::Discriminant<Language>,
        ModeKey,
        &'static str,
    ) {
        (&self.old, &self.new, self.lang, self.mode, self.models)
    }
}

impl Key for Probe<'_> {
    fn parts(
        &self,
    ) -> (
        &str,
        &str,
        std::mem::Discriminant<Language>,
        ModeKey,
        &'static str,
    ) {
        (self.old, self.new, self.lang, self.mode, MODEL_SET)
    }
}

impl std::hash::Hash for dyn Key + '_ {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl PartialEq for dyn Key + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn Key + '_ {}

impl std::hash::Hash for Identity {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self as &dyn Key).hash(state);
    }
}

impl PartialEq for Identity {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for Identity {}

impl<'t> std::borrow::Borrow<dyn Key + 't> for Identity {
    fn borrow(&self) -> &(dyn Key + 't) {
        self
    }
}

/// One palette per thread. Charge both text lengths plus 128 bytes per entry. Reject a single entry
/// over `MEMO_BYTES`. For an admissible insertion, reset on a palette change or if either the byte
/// allowance or `MEMO_ENTRIES` would be exceeded.
#[derive(Default)]
struct Memo {
    palette: Option<Palette>,
    kept: HashMap<Identity, StableVerdict>,
    bytes: usize,
}

const MEMO_BYTES: usize = 8 << 20;
const MEMO_ENTRIES: usize = 1 << 17;

thread_local! {
    static MEMO: RefCell<Memo> = RefCell::new(Memo::default());
}

impl Memo {
    fn get(palette: &Palette, probe: &Probe<'_>) -> Option<Verdict> {
        MEMO.with_borrow(|memo| {
            (memo.palette == Some(*palette))
                .then(|| memo.kept.get(probe as &dyn Key).copied())
                .flatten()
                .map(StableVerdict::verdict)
        })
    }

    /// Keeps a stable completed answer.
    fn keep(palette: &Palette, identity: Identity, verdict: StableVerdict) {
        let cost = identity.cost();
        if cost > MEMO_BYTES {
            return;
        }
        MEMO.with_borrow_mut(|memo| {
            if memo.palette != Some(*palette)
                || memo.bytes + cost > MEMO_BYTES
                || memo.kept.len() >= MEMO_ENTRIES
            {
                *memo = Memo {
                    palette: Some(*palette),
                    ..Memo::default()
                };
            }
            memo.bytes += cost;
            memo.kept.insert(identity, verdict);
        });
    }

    /// Empties this thread's memo (tests).
    #[cfg(test)]
    pub(super) fn clear() {
        MEMO.with_borrow_mut(|memo| *memo = Memo::default());
    }

    /// The answers this thread keeps (tests).
    #[cfg(test)]
    fn len() -> usize {
        MEMO.with_borrow(|memo| memo.kept.len())
    }
}

// ===== the document's kept answers =====

/// The cockpit's kept answers ([`Tables`]): a view is the whole frame `Document` and the whole
/// `Palette`, compared exactly. Whatever else can change a pair's answer is fixed while a
/// review lives (its lines, paths and languages; the readings, escaping and tab policy of this
/// binary). A later change that can alter a reading's input (`Mode::key`, language detection,
/// displayed text, syntax style, palette reading, width models, row builders, pair identity)
/// either enters this key or begins a new review, which drops every view (Vesper's answer 0).
type KeptView = (Document, Palette);

thread_local! {
    static KEPT: RefCell<Tables<KeptView, StableVerdict>> = RefCell::new(Tables::default());
}

/// The bounds in force (a test may lower them).
fn kept_limits() -> Limits {
    #[cfg(test)]
    if let Some(limits) = TEST_KEPT_LIMITS.with(std::cell::Cell::get) {
        return limits;
    }
    Limits::RELEASED
}

#[cfg(test)]
thread_local! {
    /// Bounds a test sets for this thread ([`KeptLimitsFor`]).
    static TEST_KEPT_LIMITS: std::cell::Cell<Option<Limits>> =
        const { std::cell::Cell::new(None) };
}

/// This thread's kept-answer bounds set for a scope: the earlier ones come back when it ends,
/// a panic included (tests).
#[cfg(test)]
pub(crate) struct KeptLimitsFor(Option<Limits>);

#[cfg(test)]
impl KeptLimitsFor {
    /// Sets `limits` until the value is dropped.
    pub(crate) fn set(limits: Limits) -> Self {
        Self(TEST_KEPT_LIMITS.with(|set| set.replace(Some(limits))))
    }

    /// One view, as the store of commit `c9feefa1` kept (the landed floor members).
    pub(crate) fn one_view() -> Self {
        Self::set(Limits {
            views: 1,
            ..Limits::RELEASED
        })
    }
}

#[cfg(test)]
impl Drop for KeptLimitsFor {
    fn drop(&mut self) {
        TEST_KEPT_LIMITS.with(|set| set.set(self.0));
    }
}

/// This thread's kept answers, by view.
struct Kept;

impl Kept {
    /// Begins a frame of `document`: another review's kept answers are all dropped now.
    fn begin(document: Document) {
        KEPT.with_borrow_mut(|kept| kept.begin(document.id));
    }

    fn get(document: Document, palette: &Palette, pair: (usize, usize)) -> Option<Verdict> {
        KEPT.with_borrow_mut(|kept| kept.get(document.id, &(document, *palette), pair))
            .map(StableVerdict::verdict)
    }

    fn keep(document: Document, palette: &Palette, pair: (usize, usize), verdict: StableVerdict) {
        KEPT.with_borrow_mut(|kept| {
            kept.keep(
                document.id,
                &(document, *palette),
                pair,
                verdict,
                kept_limits(),
            );
        });
    }

    /// Makes `document`'s view with `palette` the one used last, keeping no pair (lane TUI-W3
    /// row 2: a pair of equal texts).
    fn claim(document: Document, palette: &Palette) {
        KEPT.with_borrow_mut(|kept| {
            kept.claim(document.id, &(document, *palette), kept_limits());
        });
    }

    /// The answers kept for every view (tests).
    #[cfg(test)]
    fn len() -> usize {
        KEPT.with_borrow(Tables::entries)
    }
}

/// Empties this thread's memo and kept answers (tests of other modules).
#[cfg(test)]
pub(super) fn clear_stores() {
    Memo::clear();
    KEPT.with_borrow_mut(|kept| *kept = Tables::default());
}

/// The memo's geometry key of `mode` (tests of other modules).
#[cfg(test)]
pub(super) fn memo_key(mode: Mode) -> (bool, usize, usize, usize, bool) {
    mode.key()
}

/// The views this thread keeps answers for, used last first (tests of other modules).
#[cfg(test)]
pub(super) fn kept_views() -> Vec<(Document, Palette)> {
    KEPT.with_borrow(Tables::views)
}

/// The answer the view of `document` and `palette` keeps for the pair `old`, `new`, read as a
/// frame reads it (tests of other modules).
#[cfg(test)]
pub(super) fn kept_answer(
    document: Document,
    palette: Palette,
    (old, new): (&PatchLine, &PatchLine),
) -> Option<Verdict> {
    let pair = (
        std::ptr::from_ref(old) as usize,
        std::ptr::from_ref(new) as usize,
    );
    Kept::get(document, &palette, pair)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cells::grapheme_cells;
    use crate::diffview::kept::{KEPT_PAIRS, KEPT_TABLE_BYTES};
    use crate::state::{AppEvent, LayoutMode, ReviewApp};
    use crate::theme::ThemeKind;
    use deep_diff_forge_core::PatchLineKind;
    use deep_diff_forge_patch::parse;
    use deep_diff_forge_projection::cell_width;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;
    use std::fmt::Write as _;

    fn line(kind: PatchLineKind, text: &str) -> PatchLine {
        PatchLine {
            no_newline: false,
            lossy: false,
            kind,
            old_line: (kind == PatchLineKind::Removed).then_some(1),
            new_line: (kind == PatchLineKind::Added).then_some(1),
            text: text.to_string(),
        }
    }

    fn palette() -> Palette {
        ThemeKind::Dark.palette()
    }

    fn inline(width: usize, wrap: bool) -> Mode {
        Mode::Inline(RowOptions {
            fold: true,
            side: false,
            width,
            wrap_lines: wrap,
            gutter: 4,
        })
    }

    fn side(width: usize, wrap: bool) -> Mode {
        let options = RowOptions {
            fold: true,
            side: true,
            width,
            wrap_lines: wrap,
            gutter: 4,
        };
        Mode::Side(options.col(), wrap)
    }

    fn judge(old: &str, new: &str, mode: Mode) -> Verdict {
        let (old, new) = (
            line(PatchLineKind::Removed, old),
            line(PatchLineKind::Added, new),
        );
        FrameJudge::default().judge(&old, &new, Language::Unsupported, &palette(), mode)
    }

    fn modes() -> [Mode; 4] {
        [
            inline(100, false),
            inline(100, true),
            side(100, false),
            side(100, true),
        ]
    }

    /// Vesper, answer 1, §1: the base's reading runs before every shortcut; its "alike" stands
    /// and the quick proof is not asked first. An injected base that says alike for a pair the
    /// quick proof would answer "differ" gives the note, and the quick proof is never called.
    #[test]
    fn the_base_reading_is_asked_first_and_its_alike_stands() {
        fn base_alike(_: &str, _: &str, _: usize, _: bool) -> super::super::BaseAnswer {
            super::super::BaseAnswer {
                alike: true,
                witness: Some(1),
            }
        }
        fn quick_never(_: &str, _: &str, _: super::super::BaseAnswer, _: usize, _: bool) -> bool {
            panic!("the quick proof was asked before the base's reading");
        }
        let (old, new) = (
            line(PatchLineKind::Removed, "ab"),
            line(PatchLineKind::Added, "ac"),
        );
        assert!(quick_proof(
            "ab",
            "ac",
            base_reading("ab", "ac", 51, false),
            51,
            false
        ));
        for mode in modes() {
            let verdict = FrameJudge::default().judge_with(
                (&old, &new),
                Language::Unsupported,
                &palette(),
                mode,
                Readings {
                    base: base_alike,
                    quick: quick_never,
                    ..Readings::RELEASED
                },
            );
            assert_eq!(
                verdict,
                Verdict::Alike,
                "the base's alike was not the answer"
            );
        }
    }

    /// Lane TUI-W fix round, row 4, Vesper's two controls on the new wording: (1) every pair the
    /// base reading finds alike still gets the cockpit's note (every pair of texts over an
    /// alphabet of blanks, tabs, marks, wide, U+FF9E and look-alike characters, three widths, both
    /// layouts, wrap off and on); (2) a pair only an added model finds alike can show different
    /// cells (Astra's dots: the CJK reading alike, the renderer's reading "differ", the base
    /// "differ") and its note stays true: it says a width model finds the bytes alike.
    #[test]
    fn every_base_look_alike_still_warns_and_an_added_one_says_what_it_found() {
        let units = [
            "a", " ", "\t", "\u{b7}", "\u{301}", "界", "\u{FF9E}", "\u{a0}", "x",
        ];
        let mut texts = vec![String::new()];
        for a in units {
            for b in units {
                texts.push(format!("{a}{b}"));
                texts.push(format!("q{a}{b}"));
            }
        }
        let mut alike = 0;
        for width in [44_usize, 47, 60] {
            for mode in [
                inline(width, false),
                inline(width, true),
                side(width, false),
                side(width, true),
            ] {
                let (painted, wrap) = mode.painted();
                for old in &texts {
                    for new in &texts {
                        if old == new || !base_reading(old, new, painted, wrap).alike {
                            continue;
                        }
                        alike += 1;
                        Memo::clear();
                        assert_eq!(
                            judge(old, new, mode).note(),
                            Some(COCKPIT_ALIKE),
                            "{old:?} {new:?}"
                        );
                    }
                }
            }
        }
        assert!(alike > 100, "only {alike} base look-alikes");
        let dots = "\u{b7}".repeat(36);
        let (old, new) = (format!("{dots}X"), format!("{dots}Y"));
        let mode = inline(100 - 25, false);
        let (painted, wrap) = mode.painted();
        assert!(!base_reading(&old, &new, painted, wrap).alike);
        assert!(reads_alike(&old, &new, painted, wrap, cjk_width));
        let (o, n) = (
            line(PatchLineKind::Removed, &old),
            line(PatchLineKind::Added, &new),
        );
        assert_eq!(
            drawn_reading((&o, &n), Language::Unsupported, &palette(), mode),
            Drawn::Differ
        );
        Memo::clear();
        assert_eq!(judge(&old, &new, mode).note(), Some(COCKPIT_ALIKE));
    }

    /// Vesper, answers 2 and 3: the quick proof answers only where the base, the CJK reading and
    /// the renderer's reading all say "differ" (every pair over a small alphabet, three widths,
    /// both layouts, wrap off and on).
    #[test]
    fn the_quick_proof_answers_only_where_every_model_differs() {
        // U+1F3FB (an emoji modifier, which widens the character before it in the renderer) and
        // U+FE0F (a selector, escaped by `display_safe`) since the fix round's row 11 (the Claude
        // reviewer's L6: a byte-after check that refused only U+FF9E and U+FF9F passed the member).
        let units = [
            "a",
            "b",
            " ",
            "\t",
            "\u{b7}",
            "e\u{301}",
            "\u{301}",
            "界",
            "\u{FF9E}",
            ";",
            "\u{1F3FB}",
            "\u{FE0F}",
        ];
        let mut texts = vec![String::new()];
        for a in units {
            texts.push(a.to_string());
            for b in units {
                texts.push(format!("{a}{b}"));
                texts.push(format!("x{a}{b}"));
            }
        }
        let mut proved = 0;
        for width in [44_usize, 47, 60] {
            for mode in [
                inline(width, false),
                inline(width, true),
                side(width, false),
                side(width, true),
            ] {
                let (painted, wrap) = mode.painted();
                // The same pairs again with the difference at the last compared cells, where a
                // character a mark widens is not drawn at all (plant P13: without the byte after
                // the difference, "x…aﾞ" and "x…bﾞ" were proved different there).
                let mut groups = vec![texts.clone()];
                for pad in [painted.saturating_sub(1), painted.saturating_sub(2)] {
                    let x = "x".repeat(pad);
                    groups.push(
                        units
                            .iter()
                            .flat_map(|a| units.iter().map(move |b| (a, b)))
                            .map(|(a, b)| format!("{x}{a}{b}"))
                            .collect(),
                    );
                }
                for (old, new) in groups.iter().flat_map(|group| {
                    group
                        .iter()
                        .flat_map(move |old| group.iter().map(move |new| (old, new)))
                }) {
                    {
                        if old == new {
                            continue;
                        }
                        let base = base_reading(old, new, painted, wrap);
                        if !quick_proof(old, new, base, painted, wrap) {
                            continue;
                        }
                        proved += 1;
                        let what =
                            format!("{old:?} / {new:?} at {width}, {painted} cells, wrap {wrap}");
                        assert!(
                            !base.alike,
                            "the quick proof answered where the base said alike: {what}"
                        );
                        assert!(
                            !reads_alike(old, new, painted, wrap, cjk_width),
                            "the CJK reading says alike: {what}"
                        );
                        let (o, n) = (
                            line(PatchLineKind::Removed, old),
                            line(PatchLineKind::Added, new),
                        );
                        assert_eq!(
                            drawn_reading((&o, &n), Language::Unsupported, &palette(), mode),
                            Drawn::Differ,
                            "the renderer's reading does not differ: {what}"
                        );
                    }
                }
            }
        }
        assert!(proved > 1000, "{proved}");
    }

    /// Vesper, answer 2: the truth table of the two independent axes, East-Asian ambiguous width
    /// (one or two cells) and U+FF9E/U+FF9F (as unicode-width reads them or as the renderer does):
    /// the base is (1, crate), the CJK reading (2, crate), the renderer (1, renderer). The API
    /// and the widths are named here; a change of either fails.
    #[test]
    fn the_three_models_read_the_two_axes_as_declared() {
        // (grapheme, base = unicode-width width, CJK = width_cjk, renderer = CellWidth)
        let table = [
            ("\u{b7}", 1, 2, 1),
            ("\u{2014}", 1, 2, 1),
            ("\u{2026}", 1, 2, 1),
            ("\u{FF9E}", 1, 1, 2),
            ("\u{FF9F}", 1, 1, 2),
            ("\u{FF76}\u{FF9E}", 2, 2, 3),
            ("a", 1, 1, 1),
            ("界", 2, 2, 2),
        ];
        for (grapheme, base, cjk, renderer) in table {
            assert_eq!(
                (
                    cell_width(grapheme),
                    cjk_width(grapheme),
                    grapheme_cells(grapheme)
                ),
                (base, cjk, renderer),
                "{grapheme:?}: the declared models moved ({MODEL_SET}); run the corpus measurement again"
            );
        }
    }

    /// Lane TUI-W fix round, row 6 (Astra's report, A-M1): the two undecided notes say the
    /// judgement is undecided, not that no comparison ran: a keycap pair (1, U+FE0F, U+20E3 against
    /// 2 with the same marks) shows the width note in both layouts; the geometry and budget notes
    /// are the texts as ruled.
    #[test]
    fn the_undecided_notes_say_the_judgement_is_undecided() {
        assert_eq!(
            Verdict::Undecided(Why::Width).note(),
            Some(
                "\\ look-alike judgement undecided because terminal cell width may differ from the renderer's model"
            )
        );
        assert_eq!(
            Verdict::Undecided(Why::Geometry).note(),
            Some("\\ look-alike judgement undecided because drawn-cell geometry was inconsistent")
        );
        assert_eq!(
            Verdict::Undecided(Why::Budget).note(),
            Some(
                "\\ cockpit did not compare this pair under every declared width model: comparison budget exceeded"
            )
        );
        let patch =
            "--- a/k.txt\n+++ b/k.txt\n@@ -1 +1 @@\n-1\u{fe0f}\u{20e3}\n+2\u{fe0f}\u{20e3}\n";
        let mut app = ReviewApp::from_review(&parse(patch).unwrap());
        for side in [false, true] {
            if (app.layout() == LayoutMode::SideBySide) != side {
                app.handle(AppEvent::ToggleLayout);
            }
            let frame = crate::ui::render_to_lines(&app, 260, 30).join(" ");
            let frame = frame.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                frame.contains("look-alike judgement undecided because terminal cell width"),
                "side {side}: {frame}"
            );
            assert!(!frame.contains("did not compare this pair"), "side {side}");
        }
    }

    /// Vesper, answer 2: `display_safe` comes before every reading: a joiner, a selector and a
    /// bidi control reach no reading raw (the drawn rows hold their escapes) and every reading
    /// reads the raw character and its spelled escape alike.
    #[test]
    fn display_safe_comes_before_every_reading() {
        for raw in ["\u{200d}", "\u{fe0f}", "\u{202e}"] {
            let spelled = deep_diff_forge_core::display_safe(raw).into_owned();
            assert_ne!(spelled, raw);
            let (old, new) = (format!("a{raw}b"), format!("a{spelled}b"));
            for mode in modes() {
                let (painted, wrap) = mode.painted();
                assert!(base_reading(&old, &new, painted, wrap).alike);
                assert!(reads_alike(&old, &new, painted, wrap, cjk_width));
                let (o, n) = (
                    line(PatchLineKind::Removed, &old),
                    line(PatchLineKind::Added, &new),
                );
                assert_eq!(
                    drawn_reading((&o, &n), Language::Unsupported, &palette(), mode),
                    Drawn::Alike
                );
            }
        }
    }

    /// Vesper, answer 3, §1: under a spent added budget the base's look-alike note stands, the
    /// same note: one31.patch's shape (a pair of 31 MiB lines differing in the last byte, wrap
    /// off: the base reads the first row only and says alike).
    #[test]
    fn a_spent_budget_keeps_the_base_note_on_one31() {
        let long = "x".repeat(31 << 20);
        let (old, new) = (format!("{long}A"), format!("{long}B"));
        for budgets in [None, Some((0, 0))] {
            TEST_BUDGETS.with(|b| b.set(budgets));
            Memo::clear();
            for mode in [inline(40, false), side(80, false)] {
                let verdict = judge(&old, &new, mode);
                assert_eq!(verdict.note(), Some(COCKPIT_ALIKE), "budgets {budgets:?}");
            }
        }
        TEST_BUDGETS.with(|b| b.set(None));
    }

    /// Vesper, answer 3: a pair over its added budget whose base says "differ" is undecided with
    /// her text, and that answer is not kept.
    #[test]
    fn a_pair_over_its_budget_is_undecided_and_not_kept() {
        TEST_BUDGETS.with(|b| b.set(Some((10, usize::MAX))));
        Memo::clear();
        let verdict = judge("\u{e9}abc", "\u{e9}abd", inline(100, false));
        assert_eq!(verdict, Verdict::Undecided(Why::Budget));
        assert_eq!(verdict.note(), Some(UNDECIDED_BUDGET));
        assert_eq!(Memo::len(), 0, "a budget's answer was kept");
        TEST_BUDGETS.with(|b| b.set(None));
    }

    /// Lines whose source bytes fit a pair budget of 4,000 and whose display-safe, tab-expanded
    /// form does not (Vesper's report, M1): control characters (`\x01`, four bytes each), a bidi
    /// override (`\u{202e}`, eight for three) and tabs (four spaces for one). Each pair differs in
    /// its first character, so the base says "differ" with a witness the quick proof cannot use.
    fn heavy_pairs() -> Vec<(String, String)> {
        [
            "\u{1}".repeat(600),
            "\u{202e}".repeat(300),
            "\t".repeat(600),
        ]
        .into_iter()
        .map(|heavy| (format!("a{heavy}"), format!("b{heavy}")))
        .collect()
    }

    fn reset_counters() {
        ADMIT_CHARS.with(|c| c.set(0));
        ADDED_RAN.with(|c| c.set(0));
        DRAWN_CELLS.with(|c| c.set(0));
        crate::cells::ROW_TEXT_CALLS.with(|c| c.set(0));
    }

    /// Vesper's report, M1, her members: wrap on and off, pairs of control, bidi and tab-heavy lines
    /// whose source bytes fit the pair budget and whose displayed form passes it are undecided with
    /// the budget's note; neither added reading runs (no CJK reading, no renderer cell drawn), no
    /// row text is built, and the admission reads at most the budget and one of the lines'
    /// characters. Control: lines of the same source length whose displayed form is their source
    /// (`é`, two bytes shown as two) are admitted and read.
    #[test]
    fn a_pair_whose_displayed_form_passes_its_budget_is_undecided_before_any_added_reading() {
        const BUDGET: usize = 4000;
        TEST_BUDGETS.with(|b| b.set(Some((BUDGET, usize::MAX))));
        let control = (
            format!("a{}", "\u{e9}".repeat(300)),
            format!("b{}", "\u{e9}".repeat(300)),
        );
        for mode in [
            inline(100, false),
            inline(100, true),
            side(100, false),
            side(100, true),
        ] {
            for (old, new) in heavy_pairs() {
                assert!(
                    old.len() + new.len() < BUDGET / 2,
                    "the source fits the budget"
                );
                let shown = |t: &str| expand_tabs(&display_safe(t)).len();
                assert!(
                    shown(&old) + shown(&new) > BUDGET,
                    "the shown form passes it"
                );
                Memo::clear();
                reset_counters();
                let verdict = judge(&old, &new, mode);
                assert_eq!(verdict, Verdict::Undecided(Why::Budget), "{old:?}");
                assert_eq!(
                    ADDED_RAN.with(std::cell::Cell::get),
                    0,
                    "an added reading ran"
                );
                assert_eq!(
                    DRAWN_CELLS.with(std::cell::Cell::get),
                    0,
                    "the renderer drew"
                );
                assert_eq!(
                    crate::cells::ROW_TEXT_CALLS.with(std::cell::Cell::get),
                    0,
                    "the admission built a row text"
                );
                assert!(ADMIT_CHARS.with(std::cell::Cell::get) <= BUDGET + 1);
            }
            Memo::clear();
            reset_counters();
            let verdict = judge(&control.0, &control.1, mode);
            assert_ne!(
                verdict,
                Verdict::Undecided(Why::Budget),
                "the control was refused"
            );
            assert_eq!(
                ADDED_RAN.with(std::cell::Cell::get),
                1,
                "the control did not run"
            );
        }
        TEST_BUDGETS.with(|b| b.set(None));
    }

    /// Vesper's report, M1: the admission stops at the limit. A line of a million control
    /// characters (four million shown bytes) against a pair budget of 4,000: the count reads at
    /// most 4,001 characters, wrap on and off.
    #[test]
    fn the_admission_stops_once_the_limit_is_passed() {
        TEST_BUDGETS.with(|b| b.set(Some((4000, usize::MAX))));
        let heavy = "\u{1}".repeat(1_000_000);
        let (old, new) = (format!("a{heavy}"), format!("b{heavy}"));
        for mode in [
            inline(100, false),
            inline(100, true),
            side(100, false),
            side(100, true),
        ] {
            Memo::clear();
            reset_counters();
            assert_eq!(judge(&old, &new, mode), Verdict::Undecided(Why::Budget));
            let read = ADMIT_CHARS.with(std::cell::Cell::get);
            assert!(read <= 4001, "the admission read {read} characters");
            assert_eq!(crate::cells::ROW_TEXT_CALLS.with(std::cell::Cell::get), 0);
        }
        TEST_BUDGETS.with(|b| b.set(None));
    }

    /// Vesper's report, M1: what is charged covers the work admitted: for every admitted pair the
    /// charge (the frame's account less the base's bytes) is at least the bytes the CJK reading
    /// reads (both lines after `display_safe` and tab expansion) plus the cells the renderer's
    /// reading drew, wrap on and off, narrow and wide.
    #[test]
    fn the_charge_covers_the_work_it_admits() {
        let lines = [
            "a\u{301}\u{301}x\ty\u{202e}z",
            "\u{1}\u{1}\t\u{600}a\u{FF9E}",
            "界界界\u{1F1E6}\u{1F1E6}\u{1F3FB}",
            "\u{1100}\u{1161}\u{e9}\u{b7}\u{b7}",
        ];
        let mut ran = 0;
        for width in [24_usize, 41, 100] {
            for mode in [
                inline(width, false),
                inline(width, true),
                side(width, false),
                side(width, true),
            ] {
                for old in lines {
                    for new in lines {
                        let new = format!("{new}q");
                        let (o, n) = (
                            line(PatchLineKind::Removed, old),
                            line(PatchLineKind::Added, &new),
                        );
                        Memo::clear();
                        reset_counters();
                        let mut frame = FrameJudge::default();
                        let _ = frame.judge(&o, &n, Language::Unsupported, &palette(), mode);
                        if ADDED_RAN.with(std::cell::Cell::get) == 0 {
                            continue;
                        }
                        ran += 1;
                        let charge = frame.spent - (old.len() + new.len());
                        let shown = |t: &str| expand_tabs(&display_safe(t)).len();
                        let work =
                            shown(old) + shown(&new) + DRAWN_CELLS.with(std::cell::Cell::get);
                        assert!(
                            charge >= work,
                            "{old:?} {new:?}: charged {charge}, did {work}"
                        );
                    }
                }
            }
        }
        assert!(ran > 50, "only {ran} pairs ran the added readings");
    }

    /// Vesper's report, M1: frame exhaustion. With a frame budget that holds two pairs' added work
    /// and not three, the third pair is skipped after the admission read at most what the frame
    /// had left and one; the frame then shows its summary; every later pair is skipped with no
    /// admission at all, a pair over its own budget too; a later base look-alike still gets its note.
    #[test]
    fn the_frame_runs_out_where_its_budget_does() {
        let mode = inline(100, false);
        // Every line lives to the test's end: the frame keeps its answers by the lines' addresses.
        let mut pairs: Vec<(PatchLine, PatchLine)> = (0..4)
            .map(|k| {
                (
                    line(PatchLineKind::Removed, &format!("a\u{e9}{k}")),
                    line(PatchLineKind::Added, &format!("b\u{e9}{k}")),
                )
            })
            .collect();
        pairs.push((
            line(
                PatchLineKind::Removed,
                &format!("a{}", "\u{1}".repeat(9000)),
            ),
            line(PatchLineKind::Added, &format!("b{}", "\u{1}".repeat(9000))),
        ));
        pairs.push((
            line(PatchLineKind::Removed, "x "),
            line(PatchLineKind::Added, "x"),
        ));
        let one = admitted_cost((&pairs[0].0, &pairs[0].1), mode, usize::MAX);
        let base = pairs[0].0.text.len() + pairs[0].1.text.len();
        let frame_budget = 3 * base + 2 * one + one / 2;
        TEST_BUDGETS.with(|b| b.set(Some((usize::MAX, frame_budget))));
        Memo::clear();
        let mut frame = FrameJudge::default();
        let pal = palette();
        let judge = |k: usize, frame: &mut FrameJudge| {
            frame.judge(&pairs[k].0, &pairs[k].1, Language::Unsupported, &pal, mode)
        };
        for k in 0..2 {
            let v = judge(k, &mut frame);
            assert!(
                matches!(v, Verdict::Differ | Verdict::Alike),
                "pair {k}: {v:?}"
            );
        }
        assert!(frame.summary().is_none());
        let left = frame_budget - frame.spent - base;
        assert!(left < one, "the third pair fits");
        reset_counters();
        assert_eq!(judge(2, &mut frame), Verdict::Skipped);
        assert!(ADMIT_CHARS.with(std::cell::Cell::get) <= left + 1);
        assert!(frame.summary().is_some(), "no summary");
        reset_counters();
        // A later pair, and a pair over its own budget, are skipped with no admission at all.
        assert_eq!(judge(3, &mut frame), Verdict::Skipped);
        assert_eq!(judge(4, &mut frame), Verdict::Skipped);
        assert_eq!(
            ADMIT_CHARS.with(std::cell::Cell::get),
            0,
            "an admission ran"
        );
        // A later base look-alike still gets its note.
        assert_eq!(judge(5, &mut frame), Verdict::Alike);
        assert_eq!(frame.skipped, 3);
        TEST_BUDGETS.with(|b| b.set(None));
    }

    /// A patch of `n` pairs `\u{e9}line K old` / `\u{e9}line K new` (the Claude reviewer's
    /// `many300k` shape: every pair runs the added readings).
    fn many_pairs(n: usize) -> String {
        let mut patch = format!("--- a/x.txt\n+++ b/x.txt\n@@ -1,{n} +1,{n} @@\n");
        for i in 0..n {
            let _ = writeln!(patch, "-\u{e9}line {i} old");
        }
        for i in 0..n {
            let _ = writeln!(patch, "+\u{e9}line {i} new");
        }
        patch
    }

    /// Lane TUI-W fix round, row 3 (the Claude reviewer's M2): a document's complete answers are
    /// kept for its next frame, so a scrolled frame runs no added reading again, even with the memo
    /// emptied between the frames; a clone of the app is another document, and another width
    /// another geometry: both read again. A pair the frame budget skipped is not kept, so a later
    /// frame reads it, and once every pair is answered the frame summary is gone.
    #[test]
    fn a_document_keeps_its_complete_answers_for_its_next_frame() {
        let review = parse(&many_pairs(300)).unwrap();
        let mut app = ReviewApp::from_review(&review);
        app.handle(AppEvent::ToggleFold);
        let pal = palette();
        let frame = |app: &ReviewApp, width: usize| {
            Memo::clear();
            reset_counters();
            let window = super::super::diff_window(app, &pal, width, 0, 40);
            (
                ADDED_RAN.with(std::cell::Cell::get),
                window.footer.is_some(),
            )
        };
        let (ran, _) = frame(&app, 100);
        assert_eq!(ran, 300, "the first frame");
        assert_eq!(Kept::len(), 300);
        assert_eq!(frame(&app, 100), (0, false), "the next frame read again");
        let other = app.clone();
        assert_eq!(frame(&other, 100).0, 300, "a clone is another document");
        assert_eq!(frame(&app, 101).0, 300, "another width is another geometry");
        // A frame budget of about 100 pairs: the skipped pairs are not kept, and are read by later
        // frames until every pair is answered.
        let one = 2 * "\u{e9}line 100 old".len() + 2 * 102;
        TEST_BUDGETS.with(|b| b.set(Some((usize::MAX, 100 * (one + 40)))));
        let fresh = app.clone();
        let mut summaries = Vec::new();
        for _ in 0..6 {
            let (_, summary) = frame(&fresh, 102);
            summaries.push(summary);
        }
        TEST_BUDGETS.with(|b| b.set(None));
        assert!(summaries[0], "the first frame skipped no pair");
        assert_eq!(summaries.last(), Some(&false), "{summaries:?}");
        assert_eq!(Kept::len(), 300);
    }

    /// Vesper's answer 1: the objects of the kept answers with four views (their `Document`
    /// and `Palette` keys and maps, the list, the counters) take under 1 MiB beside the arrays'
    /// 63 MiB, so the whole store stays under 64 MiB.
    #[test]
    fn the_kept_objects_are_under_one_mib() {
        let objects = Tables::<KeptView, StableVerdict>::object_bytes();
        println!("the kept answers' objects: {objects} bytes");
        assert!(
            objects < 1 << 20 && KEPT_TABLE_BYTES + (1 << 20) <= 64 << 20,
            "the kept answers' objects take {objects} bytes"
        );
    }

    /// The high-water mark of this process's resident memory in kB (`VmHWM`).
    #[cfg(target_os = "linux")]
    fn high_water_kib() -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status
            .lines()
            .find(|line| line.starts_with("VmHWM:"))
            .unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    /// Lane TUI-W4, Vesper's answer 2 (iii), corroboration only: two parser-maximum views kept
    /// through their last growth raise this process's resident high-water mark by at least
    /// 48 MiB (the two views' arrays are 50 MiB; anything less means the arrangement did not
    /// run as stated, and the run is inconclusive, not green). It prints the rise and asserts no
    /// upper bound (Vesper's answer 3, A). Resident memory is the whole process's and the
    /// allocator's, so this proves no part of the kept answers' byte formula; that is the
    /// external counting-allocator receipt's, and `the_growth_rule_is_the_standard_librarys`
    /// fails when the formula drifts. Linux only, as Vesper asks: it reads `/proc/self/status`
    /// (this one ignored member is the exception to the rule against Linux-only names in new
    /// tests); elsewhere it says so and proves nothing. Run it alone: `cargo test --release -p
    /// deep-diff-forge-tui --lib -- --ignored --exact
    /// diffview::judge::tests::the_kept_answers_high_water_mark --test-threads=1 --nocapture`.
    #[test]
    #[ignore = "Linux only; reads the process's resident high-water mark; run alone"]
    fn the_kept_answers_high_water_mark() {
        #[cfg(not(target_os = "linux"))]
        println!("SKIPPED: not Linux; this member proves nothing about allocation here");
        #[cfg(target_os = "linux")]
        {
            const MIN_RISE_KIB: usize = 48 << 10;
            let pal = palette();
            let views = [100, 101].map(|width| Document {
                id: u64::MAX - 60,
                width,
                side: false,
                wrap: false,
            });
            clear_stores();
            let before = high_water_kib();
            for doc in views {
                for k in 0..KEPT_PAIRS {
                    Kept::keep(doc, &pal, (k, k), StableVerdict::Differ);
                }
            }
            let after = high_water_kib();
            let ran = (Kept::len(), kept_views().len());
            clear_stores();
            let rise = after.saturating_sub(before);
            println!("VmHWM before {before} kB, after {after} kB, rise {rise} kB; kept {ran:?}");
            assert_eq!(
                ran,
                (2 * KEPT_PAIRS, 2),
                "INCONCLUSIVE: the parser-maximum arrangement did not run"
            );
            assert!(
                rise >= MIN_RISE_KIB,
                "INCONCLUSIVE: the high-water mark rose {rise} kB, under the stated {MIN_RISE_KIB}"
            );
        }
    }

    /// Lane TUI-W fix round, row 3: the document's kept answers are bounded: past [`KEPT_PAIRS`]
    /// a pair is not kept; another document empties them.
    #[test]
    fn the_kept_answers_are_bounded() {
        let doc = Document {
            id: u64::MAX,
            width: 80,
            side: false,
            wrap: false,
        };
        let pal = palette();
        for k in 0..KEPT_PAIRS + 10 {
            Kept::keep(doc, &pal, (k, k), StableVerdict::Differ);
        }
        assert_eq!(Kept::len(), KEPT_PAIRS);
        assert_eq!(Kept::get(doc, &pal, (KEPT_PAIRS + 5, KEPT_PAIRS + 5)), None);
        assert_eq!(Kept::get(doc, &pal, (7, 7)), Some(Verdict::Differ));
        let other = Document {
            id: u64::MAX - 1,
            ..doc
        };
        Kept::keep(other, &pal, (1, 1), StableVerdict::Alike);
        assert_eq!(Kept::len(), 1);
        assert_eq!(Kept::get(doc, &pal, (7, 7)), None);
    }

    /// Vesper, answer 3: many pairs and a frame budget that runs out: ONE summary in the pane's
    /// foot, no budget note per pair, and a later pair's base note still shown.
    #[test]
    fn a_spent_frame_budget_gives_one_summary_and_keeps_later_base_notes() {
        let mut patch = String::from("--- a/x.txt\n+++ b/x.txt\n@@ -1,41 +1,41 @@\n");
        for i in 0..40 {
            let _ = writeln!(patch, "-\u{e9}line {i} old");
        }
        patch.push_str("-tail\tx\n");
        for i in 0..40 {
            let _ = writeln!(patch, "+\u{e9}line {i} new");
        }
        patch.push_str("+tail    x\n");
        TEST_BUDGETS.with(|b| b.set(Some((usize::MAX, 400))));
        Memo::clear();
        for side in [false, true] {
            let mut app = ReviewApp::from_review(&parse(&patch).unwrap());
            app.handle(AppEvent::ToggleFold);
            if side {
                app.handle(AppEvent::ToggleLayout);
            }
            assert_eq!(app.layout() == LayoutMode::SideBySide, side);
            let mut terminal = Terminal::new(TestBackend::new(120, 200)).unwrap();
            terminal.draw(|out| crate::ui::render(out, &app)).unwrap();
            let screen: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect();
            let summary_words = "comparison budget exceeded; the released unicode-width";
            assert_eq!(
                screen.matches(summary_words).count(),
                1,
                "side {side}: {screen}"
            );
            assert!(!screen.contains("did not compare this pair"), "side {side}");
            assert!(
                screen.contains("different bytes look alike"),
                "side {side}: a later base note is gone"
            );
        }
        TEST_BUDGETS.with(|b| b.set(None));
    }

    /// Vesper, answer 3, §2: a foreground is left out only on an ordinary blank whose modifiers
    /// cannot paint it; reverse and underline paint it, and a glyph's is its colour.
    #[test]
    fn a_blank_s_foreground_counts_only_where_it_is_painted() {
        let p = palette();
        let compare = |a: Style, b: Style, symbol: &str| {
            let mut x = Buffer::empty(Rect::new(0, 0, 1, 1));
            let mut y = Buffer::empty(Rect::new(0, 0, 1, 1));
            x[(0, 0)].set_symbol(symbol).set_style(a);
            y[(0, 0)].set_symbol(symbol).set_style(b);
            units(&x, 0, 0..1, &p) == units(&y, 0, 0..1, &p)
        };
        let (red, blue) = (
            Style::default().fg(Color::Red),
            Style::default().fg(Color::Blue),
        );
        // The comment-pad case of row 4b: a blank's foreground paints nothing.
        assert!(compare(red.bg(p.removed_bg), blue.bg(p.added_bg), " "));
        assert!(!compare(
            red.add_modifier(Modifier::REVERSED),
            blue.add_modifier(Modifier::REVERSED),
            " "
        ));
        assert!(!compare(
            red.add_modifier(Modifier::UNDERLINED),
            blue.add_modifier(Modifier::UNDERLINED),
            " "
        ));
        assert!(!compare(red, blue, "x"));
        assert!(!compare(red, red.add_modifier(Modifier::UNDERLINED), " "));
    }

    /// Lane TUI-W fix round, row 9 (the Claude reviewer's L3): an inline drawn row whose bar or
    /// marker is not where the builder put it is undecided ("Broken"), never "differ": rows with
    /// no bar, and rows whose marker is the other side's.
    #[test]
    fn a_misplaced_inline_marker_is_never_differ() {
        let rows = |text: &'static str| -> Box<dyn Iterator<Item = Line<'static>>> {
            Box::new(std::iter::once(Line::from(text)))
        };
        let (marker, text) = (13, 15..60);
        let no_bar = "this row holds no bar and no marker, anywhere at all";
        assert_eq!(
            compare_inline(
                (rows(no_bar), rows(no_bar)),
                &palette(),
                60,
                (marker, text.clone())
            ),
            Drawn::Broken
        );
        let plus = "▌            + same text";
        assert_eq!(
            compare_inline((rows(plus), rows(plus)), &palette(), 60, (marker, text)),
            Drawn::Broken
        );
    }

    /// A renderer's reading as [`Readings`] holds it.
    type DrawnReading = fn((&PatchLine, &PatchLine), Language, &Palette, Mode) -> Drawn;

    /// A context that stops a pair before its answer: its name, the renderer's reading, the
    /// budgets, and the result it gives.
    type Stopped = (&'static str, DrawnReading, Option<(usize, usize)>, Verdict);

    /// A removed line and its added pair.
    fn pair(old: &str, new: &str) -> (PatchLine, PatchLine) {
        (
            line(PatchLineKind::Removed, old),
            line(PatchLineKind::Added, new),
        )
    }

    /// The added readings run since the counters were reset.
    fn added_ran() -> usize {
        ADDED_RAN.with(std::cell::Cell::get)
    }

    /// A keycap pair and a regional-indicator pair modeled on N1. In this view all three readings
    /// distinguish each pair and the width check remains undecided.
    const WIDTH_PAIRS: [(&str, &str); 2] = [
        ("k = 1\u{FE0F}\u{20E3}", "k = 2\u{FE0F}\u{20E3}"),
        ("\u{1F1E6}\u{1F1FA} flag", "\u{1F1E6}\u{1F1F9} flag"),
    ];

    /// Lane TUI-W2, row 1 (Vesper's answer 5, her first member): a real keycap or
    /// regional-indicator width answer, made once by the public `judge` with the real readings, is
    /// kept in both bounded stores: a second document has it from the memo with no added reading;
    /// with the memo emptied, a later frame of that document has it from its kept answers with no
    /// added reading, and with the same note.
    #[test]
    fn width_undecided_is_kept_in_both_bounded_stores() {
        let mode = inline(100, false);
        let pal = palette();
        let doc = Document {
            id: u64::MAX - 11,
            width: 100,
            side: false,
            wrap: false,
        };
        let other = Document {
            id: u64::MAX - 12,
            ..doc
        };
        let width = Verdict::Undecided(Why::Width);
        for (old, new) in WIDTH_PAIRS {
            let first = pair(old, new);
            Memo::clear();
            reset_counters();
            let verdict =
                FrameJudge::of(doc).judge(&first.0, &first.1, Language::Unsupported, &pal, mode);
            assert_eq!(verdict, width, "{old:?}");
            assert_eq!(verdict.note(), Some(UNDECIDED_WIDTH), "{old:?}");
            assert_eq!(added_ran(), 1, "{old:?}: the added readings did not run");
            // Another document, other lines with the same texts: the memo answers.
            let second = pair(old, new);
            reset_counters();
            let verdict = FrameJudge::of(other).judge(
                &second.0,
                &second.1,
                Language::Unsupported,
                &pal,
                mode,
            );
            assert_eq!(verdict, width, "{old:?}");
            assert_eq!(
                added_ran(),
                0,
                "{old:?}: the memo did not answer the width result for another document"
            );
            // The memo emptied: the document's next frame has it from its kept answers.
            Memo::clear();
            reset_counters();
            let verdict = FrameJudge::of(other).judge(
                &second.0,
                &second.1,
                Language::Unsupported,
                &pal,
                mode,
            );
            assert_eq!(
                added_ran(),
                0,
                "{old:?}: the kept answers did not answer the width result for the document's next frame"
            );
            assert_eq!(verdict, width, "{old:?}");
            assert_eq!(verdict.note(), Some(UNDECIDED_WIDTH), "{old:?}");
        }
    }

    /// Lane TUI-W2, row 1 (Vesper's answer 5, her second member). Vary the memo's text, language,
    /// layout, width, gutter, wrap and palette. With the memo cleared, vary the document identity,
    /// width, layout, wrap and palette used for document lookup. Each change requires a new
    /// reading. An unchanged key reuses the answer.
    #[test]
    fn width_cache_key_covers_every_reading_input() {
        the_memo_s_key_covers_every_reading_input();
        the_kept_answers_key_covers_their_frame();
    }

    /// The memo's part of [`width_cache_key_covers_every_reading_input`]: no document, so only
    /// the memo can answer.
    fn the_memo_s_key_covers_every_reading_input() {
        fn gutter(gutter: usize) -> Mode {
            Mode::Inline(RowOptions {
                fold: true,
                side: false,
                width: 100,
                wrap_lines: false,
                gutter,
            })
        }
        let (old, new) = WIDTH_PAIRS[0];
        let (dark, mono) = (palette(), ThemeKind::Mono.palette());
        let base = (
            pair(old, new),
            Language::Unsupported,
            inline(100, false),
            dark,
        );
        let width = Verdict::Undecided(Why::Width);
        // The memo: no document, so only the memo can answer.
        let memo =
            |(lines, lang, mode, pal): &((PatchLine, PatchLine), Language, Mode, Palette)| {
                reset_counters();
                let verdict = FrameJudge::default().judge(&lines.0, &lines.1, *lang, pal, *mode);
                (verdict, added_ran())
            };
        let changes = [
            (
                "text",
                (
                    pair(old, "k = 3\u{FE0F}\u{20E3}"),
                    Language::Unsupported,
                    inline(100, false),
                    dark,
                ),
            ),
            (
                "language",
                (pair(old, new), Language::Rust, inline(100, false), dark),
            ),
            (
                "layout",
                (
                    pair(old, new),
                    Language::Unsupported,
                    side(100, false),
                    dark,
                ),
            ),
            (
                "width",
                (
                    pair(old, new),
                    Language::Unsupported,
                    inline(101, false),
                    dark,
                ),
            ),
            (
                "gutter",
                (pair(old, new), Language::Unsupported, gutter(7), dark),
            ),
            (
                "wrap",
                (
                    pair(old, new),
                    Language::Unsupported,
                    inline(100, true),
                    dark,
                ),
            ),
            (
                "palette",
                (
                    pair(old, new),
                    Language::Unsupported,
                    inline(100, false),
                    mono,
                ),
            ),
        ];
        for (name, changed) in &changes {
            Memo::clear();
            assert_eq!(memo(&base), (width, 1), "{name}: the first reading");
            assert_eq!(
                memo(&base),
                (width, 0),
                "{name}: the memo did not answer its own key"
            );
            assert_eq!(
                memo(changed).1,
                1,
                "the memo answered across a change of {name}"
            );
        }
    }

    /// The document store's part of [`width_cache_key_covers_every_reading_input`]: the memo
    /// emptied before each frame, so only the kept answers can answer.
    fn the_kept_answers_key_covers_their_frame() {
        let (old, new) = WIDTH_PAIRS[0];
        let (dark, mono) = (palette(), ThemeKind::Mono.palette());
        let width = Verdict::Undecided(Why::Width);
        let doc = Document {
            id: u64::MAX - 13,
            width: 100,
            side: false,
            wrap: false,
        };
        let (lines, mode) = (pair(old, new), inline(100, false));
        let kept = |doc: Document, pal: &Palette| {
            Memo::clear();
            reset_counters();
            let verdict =
                FrameJudge::of(doc).judge(&lines.0, &lines.1, Language::Unsupported, pal, mode);
            (verdict, added_ran())
        };
        let others = [
            (
                "document",
                Document {
                    id: u64::MAX - 14,
                    ..doc
                },
                dark,
            ),
            ("width", Document { width: 101, ..doc }, dark),
            ("layout", Document { side: true, ..doc }, dark),
            ("wrap", Document { wrap: true, ..doc }, dark),
            ("palette", doc, mono),
        ];
        for (name, changed, pal) in &others {
            kept(doc, &dark);
            assert_eq!(
                kept(doc, &dark),
                (width, 0),
                "{name}: the kept answers did not answer their own key"
            );
            assert_eq!(
                kept(*changed, pal).1,
                1,
                "the kept answers answered across a change of {name}"
            );
        }
    }

    /// Lane TUI-W2, row 1 (Vesper's answer 5, her third member; the geometry half of lane TUI-W's
    /// `geometry_and_width_answers_are_never_kept`). A broken geometry, pair-budget refusal or
    /// frame skip leaves no cached answer for this pair. The memo stays empty and the kept answers
    /// hold none (another review's one entry goes at the frame's begin, lane TUI-W4). With normal
    /// readings and budgets the pair is read again. A completed
    /// `Differ` result can enter both stores. Since lane TUI-W4 the seeded entry is another
    /// review's, which the frame's door drops, so two things are shown apart: no kept entry after
    /// the contextual result proves that result was not inserted (admitting every `Undecided`
    /// makes that assertion fail), and the door's drop of another review's answers is proven by
    /// `another_review_drops_every_view_before_its_frame_asks` and the plant that removes the door.
    #[test]
    fn contextual_undecided_results_are_never_kept() {
        fn broken(_: (&PatchLine, &PatchLine), _: Language, _: &Palette, _: Mode) -> Drawn {
            Drawn::Broken
        }
        let doc = Document {
            id: u64::MAX - 7,
            width: 100,
            side: false,
            wrap: false,
        };
        let mode = inline(100, false);
        let pal = palette();
        let (old, new) = WIDTH_PAIRS[0];
        let keycap = pair(old, new);
        let base = old.len() + new.len();
        let stopped: [Stopped; 3] = [
            ("geometry", broken, None, Verdict::Undecided(Why::Geometry)),
            (
                "the pair's budget",
                Readings::RELEASED.drawn,
                Some((1, usize::MAX)),
                Verdict::Undecided(Why::Budget),
            ),
            (
                "the frame's budget",
                Readings::RELEASED.drawn,
                Some((usize::MAX, base)),
                Verdict::Skipped,
            ),
        ];
        for (name, drawn, budgets, expected) in stopped {
            Memo::clear();
            // Another review's one kept answer: this frame's begin drops it (lane TUI-W4), so the
            // kept answers' emptiness below is about the contextual result alone.
            Kept::keep(
                Document { id: 1, ..doc },
                &pal,
                (0, 0),
                StableVerdict::Differ,
            );
            TEST_BUDGETS.with(|b| b.set(budgets));
            let mut frame = FrameJudge::of(doc);
            let verdict = frame.judge_using(
                (&keycap.0, &keycap.1),
                Language::Unsupported,
                &pal,
                mode,
                Readings {
                    drawn,
                    ..Readings::RELEASED
                },
            );
            TEST_BUDGETS.with(|b| b.set(None));
            assert_eq!(verdict, expected, "{name}");
            assert_eq!(
                Memo::len(),
                0,
                "{name}: expected an empty memo after the contextual result"
            );
            assert_eq!(
                Kept::len(),
                0,
                "{name}: expected no kept entry after the contextual result"
            );
            reset_counters();
            let verdict =
                FrameJudge::of(doc).judge(&keycap.0, &keycap.1, Language::Unsupported, &pal, mode);
            assert_eq!(
                (verdict, added_ran()),
                (Verdict::Undecided(Why::Width), 1),
                "{name}: the pair was not read again"
            );
        }
        let complete = pair("\u{e9}p", "\u{e9}q");
        Memo::clear();
        Kept::keep(
            Document { id: 1, ..doc },
            &pal,
            (0, 0),
            StableVerdict::Differ,
        );
        assert_eq!(
            FrameJudge::of(doc).judge(&complete.0, &complete.1, Language::Unsupported, &pal, mode),
            Verdict::Differ
        );
        assert_eq!((Memo::len(), Kept::len()), (1, 1));
    }

    /// Lane TUI-W2, row 1 (Vesper's answer 5, her fourth member): a kept width answer in a frame
    /// whose added budget is spent is still the width answer with its note, runs no added reading
    /// and changes neither the skipped count nor the frame's warning, from the memo and from the
    /// document's kept answers alike; an uncached pair after it is counted. In a whole frame
    /// (`diff_window`), the next frame of a document whose budget runs out on a heavy pair shows
    /// the kept pair's note and the same warning.
    #[test]
    fn kept_width_does_not_become_a_base_only_pair() {
        let mode = inline(100, false);
        let pal = palette();
        let doc = Document {
            id: u64::MAX - 15,
            width: 100,
            side: false,
            wrap: false,
        };
        let other = Document {
            id: u64::MAX - 16,
            ..doc
        };
        let (old, new) = WIDTH_PAIRS[0];
        let keycap = pair(old, new);
        let heavy = pair("a\u{e9}", "b\u{e9}");
        let control = pair("k = 3\u{FE0F}\u{20E3}", "k = 4\u{FE0F}\u{20E3}");
        Memo::clear();
        assert_eq!(
            FrameJudge::of(doc).judge(&keycap.0, &keycap.1, Language::Unsupported, &pal, mode),
            Verdict::Undecided(Why::Width)
        );
        // From the memo (another document), then from the kept answers (the memo emptied).
        for (source, clear) in [("the memo", false), ("the kept answers", true)] {
            if clear {
                Memo::clear();
            }
            TEST_BUDGETS.with(|b| b.set(Some((usize::MAX, 1))));
            let mut frame = FrameJudge::of(other);
            let judge = |frame: &mut FrameJudge, lines: &(PatchLine, PatchLine)| {
                frame.judge(&lines.0, &lines.1, Language::Unsupported, &pal, mode)
            };
            assert_eq!(judge(&mut frame, &heavy), Verdict::Skipped, "{source}");
            assert_eq!(frame.summary(), Some(long_summary(1)), "{source}");
            reset_counters();
            let verdict = judge(&mut frame, &keycap);
            assert_eq!(
                (frame.skipped, frame.summary()),
                (1, Some(long_summary(1))),
                "{source}: a kept width answer was counted as a base-only pair"
            );
            assert_eq!(verdict, Verdict::Undecided(Why::Width), "{source}");
            assert_eq!(verdict.note(), Some(UNDECIDED_WIDTH), "{source}");
            assert_eq!(added_ran(), 0, "{source}: an added reading ran");
            assert!(frame.exhausted, "{source}");
            assert_eq!(judge(&mut frame, &control), Verdict::Skipped, "{source}");
            assert_eq!(
                (frame.skipped, frame.summary()),
                (2, Some(long_summary(2))),
                "{source}: the uncached control was not counted by the frame warning"
            );
            TEST_BUDGETS.with(|b| b.set(None));
        }
        // A whole frame: the keycap, a heavy pair whose released reading alone passes the frame's
        // budget, the uncached control. The first frame decides the keycap and counts the other
        // two; the next (the memo emptied) has the keycap kept and counts the same two.
        let heavy_text = "\u{e9}".repeat(2000);
        let patch = format!(
            "--- a/x.txt\n+++ b/x.txt\n@@ -1,3 +1,3 @@\n-{old}\n-a{heavy_text}\n-k = 3\u{FE0F}\u{20E3}\n+{new}\n+b{heavy_text}\n+k = 4\u{FE0F}\u{20E3}\n"
        );
        let app = ReviewApp::from_review(&parse(&patch).unwrap());
        let (width, height) = (160, 40);
        TEST_BUDGETS.with(|b| b.set(Some((usize::MAX, 4000))));
        let mut frames = Vec::new();
        for _ in 0..2 {
            Memo::clear();
            reset_counters();
            let window = super::super::diff_window(&app, &pal, width, 0, height);
            let notes = window
                .lines
                .iter()
                .filter(|row| {
                    row.spans
                        .iter()
                        .map(|s| s.content.as_ref())
                        .collect::<String>()
                        .contains("judgement undecided because terminal cell width")
                })
                .count();
            frames.push((added_ran(), notes, window.footer));
        }
        TEST_BUDGETS.with(|b| b.set(None));
        let footer = Some(super::super::footer_for(2, width, height));
        assert_eq!(frames[0], (1, 1, footer.clone()), "the first frame");
        assert_eq!(
            frames[1],
            (0, 1, footer),
            "the next frame: the kept width answer's note, no added reading, the same warning"
        );
    }

    /// Lane TUI-W3 row 2 (KI-427): side by side, a pair of equal texts (every unchanged context
    /// line, and a removed and an added line that differ only in their final newline) differs and
    /// is kept nowhere: after one frame the document's kept answers hold only its pairs of
    /// different texts, among them a keycap pair whose texts have the same length, still
    /// width-undecided.
    #[test]
    fn equal_texts_differ_and_are_kept_nowhere() {
        let (old, new) = WIDTH_PAIRS[0];
        let mut src = String::from("--- a/x.txt\n+++ b/x.txt\n@@ -1,42 +1,42 @@\n");
        for i in 0..20 {
            let _ = write!(src, "-a{i} x\n+a{i} y\n c{i}\n");
        }
        let _ = write!(
            src,
            "-{old}\n+{new}\n-e\n\\ No newline at end of file\n+e\n"
        );
        let mut app = ReviewApp::from_review(&parse(&src).unwrap());
        app.handle(AppEvent::ToggleLayout);
        assert_eq!(app.layout(), LayoutMode::SideBySide);
        clear_stores();
        let w = super::super::diff_window(&app, &palette(), 100, 0, 80);
        let notes = w
            .lines
            .iter()
            .filter(|row| {
                row.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .contains("look-alike judgement undecided")
            })
            .count();
        assert_eq!(
            notes, 1,
            "a pair of different texts was answered as a pair of equal texts"
        );
        assert_eq!(
            Kept::len(),
            21,
            "a pair of equal texts was kept, or a pair of different texts was not"
        );
        let same = pair("same", "same");
        let doc = Document {
            id: u64::MAX - 17,
            width: 100,
            side: true,
            wrap: false,
        };
        for (old, new) in [(&same.0, &same.1), (&same.0, &same.0)] {
            let mut frame = FrameJudge::of(doc);
            reset_counters();
            let verdict = frame.judge(
                old,
                new,
                Language::Unsupported,
                &palette(),
                side(100, false),
            );
            assert_eq!(verdict, Verdict::Differ);
            assert_eq!(
                (
                    frame.spent,
                    frame.skipped,
                    frame.exhausted,
                    ADMIT_CHARS.with(std::cell::Cell::get)
                ),
                (0, 0, false, 0),
                "a pair of equal texts was counted"
            );
            assert!(
                Kept::get(
                    doc,
                    &palette(),
                    (
                        std::ptr::from_ref(old) as usize,
                        std::ptr::from_ref(new) as usize
                    )
                )
                .is_none()
            );
        }
    }

    /// Lane TUI-W3 row 2: a pair of equal texts, kept nowhere, still makes the kept answers its
    /// document's, as its keep did before: another document's answers are not read again after a
    /// frame of the first.
    #[test]
    fn an_equal_text_pair_claims_the_kept_answers_as_its_keep_did() {
        let pal = palette();
        let mode = inline(100, false);
        let (a, b) = (
            Document {
                id: u64::MAX - 18,
                width: 100,
                side: false,
                wrap: false,
            },
            Document {
                id: u64::MAX - 19,
                width: 100,
                side: false,
                wrap: false,
            },
        );
        let (old, new) = WIDTH_PAIRS[0];
        let keycap = pair(old, new);
        let same = pair("same", "same");
        let key = (
            std::ptr::from_ref(&keycap.0) as usize,
            std::ptr::from_ref(&keycap.1) as usize,
        );
        for before in [true, false] {
            PATHS_OF_079836DD.with(|paths| paths.set(before));
            clear_stores();
            FrameJudge::of(a).judge(&keycap.0, &keycap.1, Language::Unsupported, &pal, mode);
            assert_eq!(
                Kept::get(a, &pal, key),
                Some(Verdict::Undecided(Why::Width))
            );
            FrameJudge::of(b).judge(&same.0, &same.1, Language::Unsupported, &pal, mode);
            PATHS_OF_079836DD.with(|paths| paths.set(false));
            assert_eq!(
                Kept::get(a, &pal, key),
                None,
                "before {before}: a frame of another document left the first one's kept answers"
            );
        }
    }

    /// Lane TUI-W fix round, row 9 (L3): the memo's bounds. Its bytes: the texts and a 128-byte
    /// allowance an answer, at most [`MEMO_BYTES`]; the answer that would pass them empties it
    /// whole first (answers of 137 bytes: it holds 61,230 and the next empties it). Its entries:
    /// at most [`MEMO_ENTRIES`], a bound the bytes reach first (8 MiB holds at most 65,536 answers
    /// of 128 bytes or more), so it binds nothing. An answer larger than the whole memo is not
    /// kept.
    #[test]
    fn the_memo_s_bounds() {
        let pal = palette();
        let mode = inline(100, false);
        let keep = |old: &str, new: &str| {
            Memo::keep(
                &pal,
                Identity::of(old, new, Language::Unsupported, mode),
                StableVerdict::Differ,
            );
        };
        Memo::clear();
        let mut peak = 0;
        for k in 0..100_000 {
            keep(&format!("{k:08}"), "n");
            let len = Memo::len();
            if len < peak {
                break;
            }
            peak = len;
        }
        let cost = 8 + 1 + 128;
        assert_eq!(
            peak,
            MEMO_BYTES / cost,
            "the memo held {peak} answers of {cost} bytes"
        );
        assert_eq!(Memo::len(), 1, "full by bytes, not emptied whole");
        const { assert!(MEMO_BYTES / 128 < MEMO_ENTRIES) };
        Memo::clear();
        let big = "x".repeat(1 << 20);
        for k in 0..3 {
            keep(&format!("{k}{big}"), &big);
        }
        assert_eq!(Memo::len(), 3);
        keep(&format!("3{big}"), &big);
        assert_eq!(Memo::len(), 1, "full by bytes, not emptied");
        let huge = "y".repeat(5 << 20);
        keep(&huge, &huge);
        assert_eq!(Memo::len(), 1, "an answer larger than the memo was kept");
    }

    /// Lane TUI-W fix round, row 9 (L3): the memo's key holds the language: an answer kept for one
    /// language does not answer for another. (A planted contrary answer for Unsupported answers
    /// for Unsupported and not for Rust.)
    #[test]
    fn the_memo_s_key_holds_the_language() {
        let pal = palette();
        let mode = inline(100, false);
        let (old, new) = ("\u{e9}let a = 1;", "\u{e9}let b = 1;");
        Memo::clear();
        Memo::keep(
            &pal,
            Identity::of(old, new, Language::Unsupported, mode),
            StableVerdict::Alike,
        );
        let (o, n) = (
            line(PatchLineKind::Removed, old),
            line(PatchLineKind::Added, new),
        );
        let judge = |lang| FrameJudge::default().judge(&o, &n, lang, &pal, mode);
        assert_eq!(judge(Language::Unsupported), Verdict::Alike, "the plant");
        assert_eq!(judge(Language::Rust), Verdict::Differ);
    }

    /// Vesper, answer 1, rows 2 and 4: a drawn row whose divider is not where the builder put it
    /// is undecided ("Broken"), never "differ".
    #[test]
    fn a_misplaced_divider_is_never_differ() {
        let rows = Box::new(std::iter::once(Line::from(
            "this row holds no divider at all, anywhere",
        )));
        let drawn = compare_side(rows, &palette(), (43, 21), (8..20, 32..43));
        assert_eq!(drawn, Drawn::Broken);
    }

    /// KI-299 and KI-300 in the renderer's reading: a mark the renderer paints in no cell, a
    /// Hangul vowel after a letter, and the halfwidth kana with a trailing blank paint alike:
    /// the note, in every mode.
    #[test]
    fn pairs_the_renderer_paints_alike_carry_the_note() {
        Memo::clear();
        for (old, new) in [
            ("\u{FF76}\u{FF9E}X", "\u{FF76}\u{FF9E}X "),
            ("\u{FF8A}\u{FF9F}X", "\u{FF8A}\u{FF9F}X "),
        ] {
            for mode in modes() {
                assert_eq!(
                    judge(old, new, mode).note(),
                    Some(COCKPIT_ALIKE),
                    "{old:?} / {new:?}"
                );
            }
        }
        // KI-299's pairs (a mark the renderer paints in no cell, a Hangul vowel after a letter):
        // since row 6 the cockpit shows the character as its code point, so the rows differ.
        for (old, new) in [("X", "\u{301}X"), ("aX", "a\u{1161}X")] {
            for mode in modes() {
                assert_eq!(judge(old, new, mode), Verdict::Differ, "{old:?} / {new:?}");
            }
        }
        // KI-300 at an unwrapped inline row's end: the base reads the cells the projection
        // counts (the difference in the row's last cell), the renderer cuts `A` and `B` both.
        let mode = inline(100, false);
        let (painted, _) = mode.painted();
        let pre = format!("\u{FF76}\u{FF9E}{}", "a".repeat(painted - 3));
        assert!(!base_reading(&format!("{pre}A"), &format!("{pre}B"), painted, false).alike);
        assert_eq!(
            judge(&format!("{pre}A"), &format!("{pre}B"), mode).note(),
            Some(COCKPIT_ALIKE)
        );
        // Controls: different glyphs differ.
        for mode in modes() {
            assert_eq!(judge("\u{e9}X", "\u{e8}X", mode), Verdict::Differ);
        }
    }

    /// The notes the CJK reading adds on the lane's corpus: one pair, in the corpus three times
    /// (its patch at three context sizes), whose difference the 23-cell side-by-side cut hides when
    /// `·` takes two cells; and a pair the 51-cell inline cut hides the same way. The base says
    /// "differ", the CJK reading "alike", the note is given.
    #[test]
    fn the_cjk_reading_adds_its_measured_notes() {
        Memo::clear();
        let cases = [
            (
                "        \"{} \u{b7} {}/{} \u{b7} {} \u{b7} fold:{} \u{b7} notes:{}\",",
                "        \"{} \u{b7} {}/{} \u{b7} viewed:{}/{} \u{b7} {} \u{b7} fold:{} \u{b7} notes:{}\",",
                23,
            ),
            (
                "[evidence](../EVIDENCE.md) \u{b7} [roadmap](ROADMAP.md).",
                "[evidence](../EVIDENCE.md) \u{b7} [roadmap](ROADMAP.md) \u{b7} [deployment framework](DEPLOYMENT_FRAMEWORK.md).",
                51,
            ),
        ];
        for (old, new, painted) in cases {
            assert!(!base_reading(old, new, painted, false).alike, "{old}");
            assert!(reads_alike(old, new, painted, false, cjk_width), "{old}");
            let mode = if painted == 23 {
                side(65, false)
            } else {
                inline(66, false)
            };
            assert_eq!(mode.painted().0, painted);
            assert_eq!(
                judge(old, new, mode).note(),
                Some(COCKPIT_ALIKE),
                "the CJK reading's note: {old}"
            );
        }
    }

    /// Keycaps, emoji modifiers and regional indicators no model said alike: undecided, never
    /// silent.
    #[test]
    fn an_uncovered_emoji_sequence_is_undecided() {
        Memo::clear();
        for (old, new) in [
            ("1\u{20E3}", "2\u{20E3}"),
            ("\u{1F44D}\u{1F3FB}", "\u{1F44D}\u{1F3FF}"),
            ("\u{1F1E6}\u{1F1FA}", "\u{1F1E6}\u{1F1F9}"),
        ] {
            assert_eq!(
                judge(old, new, inline(100, false)),
                Verdict::Undecided(Why::Width),
                "{old:?}"
            );
        }
    }

    /// Vesper, additional row 1: a width change misses the memo: the same pair alike when the cut
    /// hides its difference and different when it shows it.
    #[test]
    fn the_memo_answers_only_for_its_own_geometry() {
        Memo::clear();
        let old = format!("\u{e9}{}A", "a".repeat(60));
        let new = format!("\u{e9}{}B", "a".repeat(60));
        assert_eq!(judge(&old, &new, inline(60, false)), Verdict::Alike);
        assert_eq!(judge(&old, &new, inline(140, false)), Verdict::Differ);
        assert_eq!(judge(&old, &new, inline(60, false)), Verdict::Alike);
    }
    // ===== lane TUI-W4: the kept answers of up to four views (Vesper's answers 0 and 1) =====

    /// The frame mode of `doc`: inline or side by side, at its width and wrap.
    fn mode_of(doc: Document) -> Mode {
        if doc.side {
            side(doc.width, doc.wrap)
        } else {
            inline(doc.width, doc.wrap)
        }
    }

    /// The three stable answers on real pairs at 60 cells inline: a pair whose difference the cut
    /// hides (alike), two different texts (differ) and a keycap pair (width undecided).
    fn stable_pairs() -> [(PatchLine, PatchLine); 3] {
        [
            pair(
                &format!("\u{e9}{}A", "a".repeat(60)),
                &format!("\u{e9}{}B", "a".repeat(60)),
            ),
            pair("\u{e9}p", "\u{e9}q"),
            pair(WIDTH_PAIRS[0].0, WIDTH_PAIRS[0].1),
        ]
    }

    /// One frame of `doc` with `pal` over `pairs`: its verdicts and the added readings it ran.
    fn frame_over(
        doc: Document,
        pal: &Palette,
        pairs: &[(PatchLine, PatchLine)],
    ) -> (Vec<Verdict>, usize) {
        reset_counters();
        let mut frame = FrameJudge::of(doc);
        let verdicts = pairs
            .iter()
            .map(|(old, new)| frame.judge(old, new, Language::Unsupported, pal, mode_of(doc)))
            .collect();
        (verdicts, added_ran())
    }

    /// The views kept now, used last first.
    fn kept_views() -> Vec<KeptView> {
        KEPT.with_borrow(Tables::views)
    }

    fn palettes() -> [Palette; 3] {
        [ThemeKind::Dark, ThemeKind::Midnight, ThemeKind::Mono].map(ThemeKind::palette)
    }

    /// Lane TUI-W4, Vesper's member 1: an alike, a differ and a width answer, made in view A, are
    /// answered on a return to A after a visit to B as a fresh judgement answers them, with their
    /// notes, and no added reading runs (the memo emptied first, so only the kept answers can
    /// answer): for B another width, layout, wrap or palette, and A in every palette.
    #[test]
    fn a_revisit_answers_from_its_own_view_as_a_fresh_judgement() {
        let pairs = stable_pairs();
        let a = Document {
            id: u64::MAX - 40,
            width: 60,
            side: false,
            wrap: false,
        };
        for pal in palettes() {
            let mut others = vec![
                ("width", Document { width: 61, ..a }, pal),
                ("layout", Document { side: true, ..a }, pal),
                ("wrap", Document { wrap: true, ..a }, pal),
            ];
            others.extend(
                palettes()
                    .into_iter()
                    .filter(|other| *other != pal)
                    .map(|other| ("palette", a, other)),
            );
            for (name, b, b_pal) in others {
                clear_stores();
                let fresh = frame_over(a, &pal, &pairs);
                assert_eq!(
                    fresh.0,
                    [
                        Verdict::Alike,
                        Verdict::Differ,
                        Verdict::Undecided(Why::Width)
                    ],
                    "the fixture's three stable answers"
                );
                frame_over(b, &b_pal, &pairs);
                Memo::clear();
                let back = frame_over(a, &pal, &pairs);
                assert_eq!(
                    back,
                    (fresh.0.clone(), 0),
                    "{name}: a revisit did not answer from its own view as a fresh judgement"
                );
                assert_eq!(
                    back.0.iter().map(|v| v.note()).collect::<Vec<_>>(),
                    fresh.0.iter().map(|v| v.note()).collect::<Vec<_>>()
                );
            }
        }
    }

    /// Lane TUI-W4, Vesper's member 2: a geometry failure, a pair-budget refusal and a frame skip
    /// made in view A are not kept for A; after a visit to B, a return to A with the real readings
    /// and budgets reads the pair again.
    #[test]
    fn contextual_results_are_read_again_on_a_revisit() {
        fn broken(_: (&PatchLine, &PatchLine), _: Language, _: &Palette, _: Mode) -> Drawn {
            Drawn::Broken
        }
        let pal = palette();
        let a = Document {
            id: u64::MAX - 43,
            width: 100,
            side: false,
            wrap: false,
        };
        let b = Document { width: 101, ..a };
        let (old, new) = WIDTH_PAIRS[0];
        let keycap = pair(old, new);
        let base = old.len() + new.len();
        let stopped: [Stopped; 3] = [
            ("geometry", broken, None, Verdict::Undecided(Why::Geometry)),
            (
                "the pair's budget",
                Readings::RELEASED.drawn,
                Some((1, usize::MAX)),
                Verdict::Undecided(Why::Budget),
            ),
            (
                "the frame's budget",
                Readings::RELEASED.drawn,
                Some((usize::MAX, base)),
                Verdict::Skipped,
            ),
        ];
        for (name, drawn, budgets, expected) in stopped {
            clear_stores();
            TEST_BUDGETS.with(|b| b.set(budgets));
            let verdict = FrameJudge::of(a).judge_using(
                (&keycap.0, &keycap.1),
                Language::Unsupported,
                &pal,
                mode_of(a),
                Readings {
                    drawn,
                    ..Readings::RELEASED
                },
            );
            TEST_BUDGETS.with(|b| b.set(None));
            assert_eq!(verdict, expected, "{name}");
            frame_over(b, &pal, std::slice::from_ref(&keycap));
            assert_eq!(
                KEPT.with_borrow(|kept| kept.entries_of(&(a, pal)))
                    .unwrap_or(0),
                0,
                "{name}: a contextual result was kept for its view"
            );
            let back = frame_over(a, &pal, std::slice::from_ref(&keycap));
            assert_eq!(
                back,
                (vec![Verdict::Undecided(Why::Width)], 1),
                "{name}: a contextual result came back on a revisit"
            );
        }
    }

    /// Lane TUI-W4, Vesper's member 3: a view is its whole key. A first visit to another review,
    /// width, layout, wrap or palette is answered by no kept answer (the memo emptied first);
    /// a return to the exact earlier view is (another review's frame drops it: cold). Two pairs of
    /// the same texts in another language and gutter: the kept answer is found by the pair's
    /// place, not its text.
    #[test]
    fn a_view_is_its_whole_key() {
        let pairs = stable_pairs();
        let (dark, mono) = (palette(), ThemeKind::Mono.palette());
        let a = Document {
            id: u64::MAX - 41,
            width: 60,
            side: false,
            wrap: false,
        };
        let others = [
            ("width", Document { width: 61, ..a }, dark),
            ("layout", Document { side: true, ..a }, dark),
            ("wrap", Document { wrap: true, ..a }, dark),
            ("palette", a, mono),
            (
                "review",
                Document {
                    id: u64::MAX - 42,
                    ..a
                },
                dark,
            ),
        ];
        for (name, b, b_pal) in others {
            clear_stores();
            let cold = frame_over(a, &dark, &pairs).1;
            assert!(cold > 0, "the fixture runs added readings");
            Memo::clear();
            let first = frame_over(b, &b_pal, &pairs);
            assert_eq!(
                first.1,
                frame_over_cold(b, &b_pal, &pairs),
                "{name}: a first visit was answered from another view"
            );
            Memo::clear();
            let back = frame_over(a, &dark, &pairs).1;
            let expected = if name == "review" { cold } else { 0 };
            assert_eq!(
                back, expected,
                "{name}: a return to the earlier view was not answered by its own kept answers"
            );
        }
        clear_stores();
        let (first, second) = (pair("\u{e9}p", "\u{e9}q"), pair("\u{e9}p", "\u{e9}q"));
        FrameJudge::of(a).judge(
            &first.0,
            &first.1,
            Language::Unsupported,
            &dark,
            inline(60, false),
        );
        Memo::clear();
        reset_counters();
        let other_gutter = Mode::Inline(RowOptions {
            fold: true,
            side: false,
            width: 60,
            wrap_lines: false,
            gutter: 12,
        });
        FrameJudge::of(a).judge(&second.0, &second.1, Language::Rust, &dark, other_gutter);
        assert_eq!(
            added_ran(),
            1,
            "a kept answer was found by its text, not its place"
        );
    }

    /// The added readings a cold frame of `doc` runs over `pairs` (both stores emptied first and
    /// after).
    fn frame_over_cold(doc: Document, pal: &Palette, pairs: &[(PatchLine, PatchLine)]) -> usize {
        let saved = KEPT.with_borrow_mut(std::mem::take);
        Memo::clear();
        let ran = frame_over(doc, pal, pairs).1;
        KEPT.with_borrow_mut(|kept| *kept = saved);
        Memo::clear();
        ran
    }

    /// Lane TUI-W4, Vesper's member 4: a frame of another review drops every view of the first
    /// at once, before it asks or keeps anything: a frame that judges nothing, a frame of equal
    /// texts only and a frame the memo answers wholly. A return to the first review is cold.
    #[test]
    fn another_review_drops_every_view_before_its_frame_asks() {
        let pairs = stable_pairs();
        let (pal, mono) = (palette(), ThemeKind::Mono.palette());
        let a = Document {
            id: u64::MAX - 44,
            width: 60,
            side: false,
            wrap: false,
        };
        let b = Document {
            id: u64::MAX - 45,
            ..a
        };
        let same = pair("same", "same");
        let populate = || {
            clear_stores();
            for each in palettes() {
                frame_over(a, &each, &pairs);
            }
            assert_eq!(kept_views().len(), 3, "the fixture keeps three views");
        };
        populate();
        let _ = FrameJudge::of(b);
        assert_eq!(
            (kept_views(), Kept::len()),
            (vec![], 0),
            "a frame of another review that judged nothing left the first one's views"
        );
        populate();
        let mut frame = FrameJudge::of(b);
        assert!(
            kept_views().is_empty(),
            "a frame of another review began with the first one's views"
        );
        frame.judge(&same.0, &same.1, Language::Unsupported, &pal, mode_of(b));
        assert_eq!(
            (kept_views(), Kept::len()),
            (vec![(b, pal)], 0),
            "a frame of equal texts left the first review's views"
        );
        // The last palette populated is Mono: the memo holds its answers for these texts.
        populate();
        let copies = stable_pairs();
        let mut frame = FrameJudge::of(b);
        assert!(
            kept_views().is_empty(),
            "a frame the memo answers began with the first review's views"
        );
        reset_counters();
        for (old, new) in &copies {
            frame.judge(old, new, Language::Unsupported, &mono, mode_of(b));
        }
        assert_eq!(added_ran(), 0, "the memo did not answer the frame wholly");
        assert!(
            kept_views().iter().all(|(doc, _)| doc.id == b.id),
            "a frame the memo answered left the first review's views"
        );
        Memo::clear();
        assert!(
            frame_over(a, &pal, &pairs).1 > 0,
            "a return to the first review was not cold"
        );
    }

    /// Lane TUI-W4, Vesper's member 8: a cold view's frame counts the pairs it gives only the
    /// released reading as the landed store's (one view) does; a revisit, after another view,
    /// counts exactly the pairs a fresh frame of the uncompleted ones would (its kept answers,
    /// width and alike notes included, spend nothing and count nothing); after four other views
    /// the view is cold again and counts as before.
    #[test]
    fn a_revisit_counts_only_the_pairs_its_frame_did_not_complete() {
        let (pal, mid) = (palette(), ThemeKind::Midnight.palette());
        let a = Document {
            id: u64::MAX - 46,
            width: 100,
            side: false,
            wrap: false,
        };
        let mut pairs = vec![
            pair(WIDTH_PAIRS[0].0, WIDTH_PAIRS[0].1),
            pair(
                &format!("\u{e9}{}A", "a".repeat(100)),
                &format!("\u{e9}{}B", "a".repeat(100)),
            ),
        ];
        pairs.extend((0..40).map(|i| {
            pair(
                &format!("\u{e9}line {i} old"),
                &format!("\u{e9}line {i} new"),
            )
        }));
        let walk = |doc: Document, p: &Palette, pairs: &[(PatchLine, PatchLine)]| {
            let mut frame = FrameJudge::of(doc);
            let verdicts: Vec<Verdict> = pairs
                .iter()
                .map(|(old, new)| frame.judge(old, new, Language::Unsupported, p, mode_of(doc)))
                .collect();
            (verdicts, frame.skipped_when_spent())
        };
        TEST_BUDGETS.with(|b| b.set(Some((usize::MAX, 1500))));
        clear_stores();
        let landed = {
            let _one_view = KeptLimitsFor::one_view();
            walk(a, &pal, &pairs)
        };
        clear_stores();
        let cold = walk(a, &pal, &pairs);
        assert_eq!(
            cold, landed,
            "a cold view's frame is not the landed store's"
        );
        let cold_count = cold.1.expect("the fixture's frame budget runs out");
        assert_eq!(cold.0[0], Verdict::Undecided(Why::Width));
        assert_eq!(cold.0[1], Verdict::Alike);
        // What a fresh frame makes of the pairs the cold frame did not complete.
        let rest: Vec<(PatchLine, PatchLine)> = (0..pairs.len())
            .filter(|&i| cold.0[i] == Verdict::Skipped)
            .map(|i| pairs[i].clone())
            .collect();
        clear_stores();
        let expected = walk(
            Document {
                id: u64::MAX - 47,
                ..a
            },
            &pal,
            &rest,
        );
        clear_stores();
        walk(a, &pal, &pairs);
        walk(a, &mid, &pairs);
        let revisit = walk(a, &pal, &pairs);
        assert_eq!(
            revisit.1, expected.1,
            "the revisit's count is not the count of the pairs its frame did not complete"
        );
        assert!(
            revisit.1.unwrap_or(0) < cold_count,
            "the revisit counted no fewer"
        );
        let (mut kept, mut fresh) = (Vec::new(), Vec::new());
        for (i, verdict) in revisit.0.iter().enumerate() {
            if cold.0[i] == Verdict::Skipped {
                fresh.push(*verdict);
            } else {
                kept.push((*verdict, cold.0[i]));
            }
        }
        assert!(
            kept.iter().all(|(now, then)| now == then),
            "a kept answer or its note changed on the revisit"
        );
        assert_eq!(fresh, expected.0);
        for width in 101..105 {
            walk(Document { width, ..a }, &pal, &pairs);
        }
        Memo::clear();
        let evicted = walk(a, &pal, &pairs);
        TEST_BUDGETS.with(|b| b.set(None));
        assert_eq!(
            evicted, cold,
            "an evicted view's frame did not count as a cold one"
        );
    }

    /// Lane TUI-W4, Vesper's member 7, beside
    /// [`an_equal_text_pair_claims_the_kept_answers_as_its_keep_did`]: an equal-text claim makes
    /// its exact view the one used last, keeps no pair and counts toward the bound of views;
    /// another review's claim still drops every view.
    #[test]
    fn a_claim_uses_its_view_and_keeps_nothing() {
        let pal = palette();
        let a = Document {
            id: u64::MAX - 48,
            width: 100,
            side: false,
            wrap: false,
        };
        let (old, new) = WIDTH_PAIRS[0];
        let keycap = pair(old, new);
        let same = pair("same", "same");
        clear_stores();
        let views: Vec<Document> = (0..4)
            .map(|k| Document {
                width: 100 + k,
                ..a
            })
            .collect();
        for doc in &views {
            frame_over(*doc, &pal, std::slice::from_ref(&keycap));
        }
        FrameJudge::of(views[0]).judge(&same.0, &same.1, Language::Unsupported, &pal, mode_of(a));
        assert_eq!(Kept::len(), 4, "a claim kept a pair");
        let fifth = Document { width: 200, ..a };
        FrameJudge::of(fifth).judge(&same.0, &same.1, Language::Unsupported, &pal, mode_of(a));
        assert_eq!(
            kept_views(),
            [fifth, views[0], views[3], views[2]].map(|doc| (doc, pal)),
            "a claim did not make its view the one used last, or a new view by a claim did not \
             count toward the bound of views"
        );
        let b = Document {
            id: u64::MAX - 49,
            ..a
        };
        FrameJudge::of(b).judge(&same.0, &same.1, Language::Unsupported, &pal, mode_of(a));
        assert_eq!(
            kept_views(),
            [(b, pal)],
            "another review's claim left the first one's views"
        );
    }

    /// Lane TUI-W4, Vesper's member 10: the kept answers are this thread's (the cockpit renders
    /// on one thread; its only other thread watches signals), and emptying the stores empties
    /// every view, its use order and its bytes.
    #[test]
    fn the_kept_answers_are_this_threads_and_cleared_whole() {
        let pairs = stable_pairs();
        let pal = palette();
        let a = Document {
            id: u64::MAX - 50,
            width: 60,
            side: false,
            wrap: false,
        };
        clear_stores();
        for width in [60, 61, 62] {
            frame_over(Document { width, ..a }, &pal, &pairs);
        }
        assert!(Kept::len() > 0);
        let key = (
            std::ptr::from_ref(&pairs[1].0) as usize,
            std::ptr::from_ref(&pairs[1].1) as usize,
        );
        let elsewhere = std::thread::spawn(move || {
            (Kept::len(), Kept::get(a, &ThemeKind::Dark.palette(), key))
        })
        .join()
        .unwrap();
        assert_eq!(
            elsewhere,
            (0, None),
            "another thread saw this thread's kept answers"
        );
        clear_stores();
        assert_eq!(
            (
                Kept::len(),
                kept_views().len(),
                KEPT.with_borrow(Tables::array_bytes)
            ),
            (0, 0, Some(0)),
            "emptying the stores left a view or its bytes"
        );
    }
}

/// The floor on a corpus (lane TUI-W, ruling 1): for every paired line of every patch in the
/// list `DDF_TUIW_CORPUS` names (one path a line, relative to the list's directory or absolute),
/// in four modes, a pair the base's reading finds alike gets the look-alike note; the pairs that
/// get a note the base's reading does not give are counted and the first named. Run it in release:
/// `DDF_TUIW_CORPUS=… cargo test --release -p deep-diff-forge-tui -- --ignored the_floor_on_a_corpus --nocapture`.
#[cfg(test)]
mod corpus {
    use super::*;
    use deep_diff_forge_core::PatchLineKind;

    #[test]
    #[ignore = "reads a corpus named by DDF_TUIW_CORPUS"]
    #[expect(clippy::disallowed_methods, reason = "test: the corpus list's path")]
    fn the_floor_on_a_corpus() {
        let Ok(corpus_list) = std::env::var("DDF_TUIW_CORPUS") else {
            return;
        };
        let root = std::path::Path::new(&corpus_list)
            .parent()
            .unwrap()
            .to_path_buf();
        let palette = crate::theme::ThemeKind::Dark.palette();
        let opts = |width: usize, side: bool, wrap: bool, gutter: usize| RowOptions {
            fold: true,
            side,
            width,
            wrap_lines: wrap,
            gutter,
        };
        // Each file's own number width, as the pane takes it.
        let modes = |gutter: usize| {
            [
                (
                    "inline 66 columns",
                    Mode::Inline(opts(66, false, false, gutter)),
                ),
                (
                    "inline 66 columns wrap",
                    Mode::Inline(opts(66, false, true, gutter)),
                ),
                (
                    "side 65 columns",
                    Mode::Side(opts(65, true, false, gutter).col(), false),
                ),
                (
                    "side 65 columns wrap",
                    Mode::Side(opts(65, true, true, gutter).col(), true),
                ),
            ]
        };
        let (mut pairs, mut lost, mut added) =
            (0_usize, 0_usize, std::collections::BTreeMap::new());
        let mut named: Vec<String> = Vec::new();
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
            for file in &files {
                let lang = deep_diff_forge_syntax::detect_language(&file.path);
                let modes = modes(deep_diff_forge_projection::gutter_width(file));
                for hunk in &file.patch_twin.hunks {
                    let partner = super::super::partners(&hunk.lines);
                    for (new, old) in hunk.lines.iter().zip(partner) {
                        let Some(old) = old.map(|k| &hunk.lines[k]) else {
                            continue;
                        };
                        debug_assert_eq!(new.kind, PatchLineKind::Added);
                        pairs += 1;
                        for (name, mode) in modes {
                            let (painted, wrap) = mode.painted();
                            let base =
                                super::super::paints_alike(&old.text, &new.text, painted, wrap);
                            let verdict =
                                FrameJudge::default().judge(old, new, lang, &palette, mode);
                            if base && verdict != Verdict::Alike {
                                lost += 1;
                                named.push(format!(
                                    "LOST {name}: {rel}: {:?} / {:?} -> {verdict:?}",
                                    old.text, new.text
                                ));
                            }
                            if !base && verdict.note().is_some() {
                                *added
                                    .entry(format!("{name}: {verdict:?}"))
                                    .or_insert(0_usize) += 1;
                                if named.len() < 40 {
                                    named.push(format!(
                                        "ADDED {name} {verdict:?}: {rel}: {:?} / {:?}",
                                        old.text, new.text
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        println!("pairs {pairs}; lost {lost}; added {added:?}");
        for n in &named {
            println!("{}", n.chars().take(400).collect::<String>());
        }
        assert_eq!(lost, 0);
    }
}
