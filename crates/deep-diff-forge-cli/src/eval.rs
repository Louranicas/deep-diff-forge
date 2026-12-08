// DDF integration: the evaluation corpus and its metrics (plan 2026-10-30, M3 evaluation).
// Design/status: docs/PLAN_AGENT_EVIDENCE_AND_OBSERVABILITY.md#system-m-monitoring-evaluation-and-benchmarking
// Module index: docs/ARCHITECTURE.md#crates-as-built-030
//! `deep-diff-forge eval`: score the engine against a labelled corpus and print a receipt
//! (`deep-diff-forge.eval.v0`). The corpus is `fixtures/eval/MANIFEST.json`, which lists every
//! case with its file's SHA-256, its origin and its labels:
//!
//! - **ranking** cases: pairs of paths, the first of which must rank above the second
//!   (`must_outrank`), and `known_miss` pairs the engine orders wrongly today;
//! - **evidence** cases: the evidence items expected, `known_miss` items the engine does not
//!   find, and `known_false_positive` items it reports but should not. Any other item is a false
//!   positive.
//! - **findings** cases: the verdict expected for each finding, in order.
//!
//! A declared miss is a limit the corpus admits, not a pass: it counts as wrong in its metric
//! (ranking pairs, recall or precision) and is listed in the receipt's `declared`, but it is not
//! a failure. It becomes one when the engine gets it right, so the label moves with the engine.
//!
//! The receipt also splits evidence precision and recall by signal (`by_signal`) and by the
//! language of the item's file (`by_language`); each adds up to the two evidence metrics. The
//! text summary prints the four metrics only. A case whose patch the parser refuses is listed
//! in `refused` with the parser's reason and is a failure; the other cases are still scored.
//!
//! The corpus cannot drift silently. The manifest is refused when a file does not match its
//! SHA-256, when a case has no `origin`, a field its kind does not read, or the id of another
//! case, and when a file of the corpus directory is named by no case. `cli/tests/eval.rs` holds
//! the floors.

use deep_diff_forge_core::PatchLineKind;
use deep_diff_forge_patch::SealedReview;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Why the corpus could not be scored.
#[derive(Debug)]
pub enum EvalError {
    /// A file is missing or unreadable.
    Read(String),
    /// The manifest or a case is malformed, or a file does not match its recorded SHA-256.
    Corpus(String),
    /// A file name or a findings file is not UTF-8: an encoding failure (exit 3), as the
    /// exit-code registry names non-UTF-8 input everywhere.
    Encoding(String),
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(m) | Self::Corpus(m) | Self::Encoding(m) => f.write_str(m),
        }
    }
}

impl EvalError {
    /// Whether the corpus's manifest itself could not be read (it is absent or unreadable, or
    /// the corpus path is no directory): what `eval` without `--corpus` meets outside a clone.
    /// A missing case file of a manifest that was read is not this (lane CLI-2, ruling 2 row 5).
    #[must_use]
    pub fn manifest_unread(&self) -> bool {
        matches!(self, Self::Read(m) if m.starts_with("MANIFEST.json: "))
    }
}

/// A case's id, for messages (`?` when it has none).
fn id(case: &Value) -> &str {
    case["id"].as_str().unwrap_or("?")
}

/// The most one corpus file (the manifest or a case's file) may hold: the findings cap, far
/// above any case. A larger file is refused before it is read whole (expert circle C5).
const FILE_BYTES: u64 = 8 * 1024 * 1024;
/// The most all the case files of one corpus may hold together: the default patch budget.
const CORPUS_BYTES: u64 = 64 * 1024 * 1024;

/// Read the corpus file `rel`, refusing it when it holds more than `cap` bytes. Only a regular
/// file is read: `MANIFEST.json` is read before [`Corpus::walk`] checks the tree, and a FIFO
/// there hung `eval` (DDF-HUNT-CLI-8).
fn read(dir: &Path, rel: &str, cap: u64) -> Result<Vec<u8>, EvalError> {
    use std::io::Read as _;
    let unreadable = |e: std::io::Error| EvalError::Read(format!("{rel}: {e}"));
    let file = crate::regular::open_regular(&dir.join(rel)).map_err(|refusal| match refusal {
        crate::regular::Refusal::Io(e) => unreadable(e),
        crate::regular::Refusal::NotRegular => {
            EvalError::Corpus(format!("{rel} is not a regular file"))
        }
    })?;
    let mut bytes = Vec::new();
    // One byte past the cap tells a file at the cap from one over it.
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.len() as u64 > cap {
        return Err(EvalError::Corpus(format!(
            "{rel} holds more than {cap} bytes, the corpus limit"
        )));
    }
    Ok(bytes)
}

fn field<'v>(case: &'v Value, key: &str) -> Result<&'v Value, EvalError> {
    case.get(key)
        .ok_or_else(|| EvalError::Corpus(format!("case {} has no {key}", id(case))))
}

fn text<'v>(case: &'v Value, key: &str) -> Result<&'v str, EvalError> {
    field(case, key)?
        .as_str()
        .ok_or_else(|| EvalError::Corpus(format!("case {}: {key} is not a string", id(case))))
}

/// The corpus directory and every regular file in it but the manifest.
struct Corpus<'d> {
    dir: &'d Path,
    /// Paths relative to `dir`, `/`-separated.
    files: BTreeSet<String>,
    /// Bytes the case files may still hold together (from [`CORPUS_BYTES`]).
    remaining: std::cell::Cell<u64>,
}

impl<'d> Corpus<'d> {
    fn walk(dir: &'d Path) -> Result<Self, EvalError> {
        let mut files = BTreeSet::new();
        let mut pending = vec![String::new()];
        while let Some(rel) = pending.pop() {
            let unreadable = |e: std::io::Error| EvalError::Read(format!("{rel}/: {e}"));
            for entry in std::fs::read_dir(dir.join(&rel)).map_err(unreadable)? {
                let entry = entry.map_err(unreadable)?;
                let Ok(name) = entry.file_name().into_string() else {
                    return Err(EvalError::Encoding(format!(
                        "{rel}/: a file name is not UTF-8"
                    )));
                };
                let path = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                // `file_type` does not follow a symlink, but `read` would: a link is refused, so
                // a case cannot reach a file outside the corpus through one.
                let kind = entry.file_type().map_err(unreadable)?;
                if kind.is_dir() {
                    pending.push(path);
                } else if kind.is_file() {
                    files.insert(path);
                } else {
                    return Err(EvalError::Corpus(format!(
                        "{path} is not a regular file: the corpus holds only files and directories"
                    )));
                }
            }
        }
        files.remove("MANIFEST.json");
        Ok(Self {
            dir,
            files,
            remaining: std::cell::Cell::new(CORPUS_BYTES),
        })
    }
}

/// The fields a case of `kind` may have: any other is refused, so a misspelt label (`known_mis`)
/// cannot be ignored. `None` for an unknown kind.
fn fields(kind: &str) -> Option<&'static [&'static str]> {
    match kind {
        "ranking" => Some(&[
            "id",
            "kind",
            "origin",
            "patch",
            "sha256",
            "must_outrank",
            "known_miss",
        ]),
        "evidence" => Some(&[
            "id",
            "kind",
            "origin",
            "patch",
            "sha256",
            "expect",
            "known_miss",
            "known_false_positive",
        ]),
        "findings" => Some(&[
            "id",
            "kind",
            "origin",
            "patch",
            "sha256",
            "findings",
            "findings_sha256",
            "expect",
        ]),
        _ => None,
    }
}

/// Check a case's shape before it is scored: a known kind, only that kind's fields, an
/// `origin`, and an id no earlier case has (recorded in `ids`).
fn admit<'v>(case: &'v Value, ids: &mut BTreeSet<&'v str>) -> Result<&'v str, EvalError> {
    let Some(object) = case.as_object() else {
        return Err(EvalError::Corpus("a case is not an object".into()));
    };
    let kind = text(case, "kind")?;
    let Some(allowed) = fields(kind) else {
        return Err(EvalError::Corpus(format!(
            "case {}: unknown kind {kind}",
            id(case)
        )));
    };
    if let Some(key) = object.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(EvalError::Corpus(format!(
            "case {}: {kind} cases have no field {key}",
            id(case)
        )));
    }
    if text(case, "origin")?.trim().is_empty() {
        return Err(EvalError::Corpus(format!(
            "case {}: origin is empty",
            id(case)
        )));
    }
    if !ids.insert(text(case, "id")?) {
        return Err(EvalError::Corpus(format!(
            "case {} is listed twice",
            id(case)
        )));
    }
    Ok(kind)
}

/// A file a case names, checked against the SHA-256 the manifest records for it. Only a file of
/// the corpus directory can be named: a path that leaves it, or names the manifest, cannot be
/// read, and [`Corpus::walk`] refuses a symlink that could lead out of it.
fn checked(
    corpus: &Corpus<'_>,
    case: &Value,
    file_key: &str,
    sha_key: &str,
) -> Result<Vec<u8>, EvalError> {
    let rel = text(case, file_key)?;
    if !corpus.files.contains(rel) {
        return Err(EvalError::Read(format!("{rel}: not a file of the corpus")));
    }
    let bytes = read(corpus.dir, rel, FILE_BYTES.min(corpus.remaining.get()))?;
    corpus
        .remaining
        .set(corpus.remaining.get() - bytes.len() as u64);
    let expected = text(case, sha_key)?;
    let actual = deep_diff_forge_core::sha256_hex(&bytes);
    if actual != expected {
        return Err(EvalError::Corpus(format!(
            "{rel} has SHA-256 {actual}, but the manifest records {expected}: update the case's labels and its hash together"
        )));
    }
    Ok(bytes)
}

/// Running totals for one metric: how many were right out of how many.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    pub right: u64,
    pub total: u64,
}

impl Tally {
    fn add(&mut self, right: bool) {
        self.total += 1;
        if right {
            self.right += 1;
        }
    }

    /// `right / total` in parts per million (1,000,000 is all right; an empty tally is all
    /// right, as nothing was missed).
    #[must_use]
    pub fn ppm(self) -> u64 {
        (self.right * 1_000_000)
            .checked_div(self.total)
            .unwrap_or(1_000_000)
    }

    fn json(self) -> Value {
        json!({"right": self.right, "total": self.total, "ppm": self.ppm()})
    }
}

/// Evidence precision and recall for one signal or one language, and the evidence cases that
/// hold an item of it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    pub precision: Tally,
    pub recall: Tally,
    pub cases: u64,
}

impl Split {
    fn json(self) -> Value {
        json!({"precision": self.precision.json(), "recall": self.recall.json(), "cases": self.cases})
    }
}

/// The scores and the failures behind them.
#[derive(Debug, Default)]
pub struct Scores {
    pub ranking_pairs: Tally,
    /// Reported evidence items that were expected, out of all reported items.
    pub evidence_precision: Tally,
    /// Expected evidence items that were reported, out of all expected items.
    pub evidence_recall: Tally,
    pub findings_verdicts: Tally,
    /// The evidence tallies split by signal and by the language of the item's file (the
    /// `eval.v0` members `by_signal` and `by_language`): each item is in one entry of each, so
    /// either map adds up to `evidence_precision` and `evidence_recall`.
    pub by_signal: BTreeMap<String, Split>,
    pub by_language: BTreeMap<String, Split>,
    /// Evidence `known_miss` items the engine does not find (the `eval.v0` field
    /// `known_misses`, unchanged in meaning; `declared` lists every kind).
    pub known_misses: u64,
    /// Declared misses, counted as wrong in their metric but not failures.
    pub declared: Vec<String>,
    pub failures: Vec<String>,
    /// Cases whose patch the parser refuses, as `{case, reason}`: not scored, and each is also
    /// a failure, so the other cases are still scored and the receipt still printed.
    pub refused: Vec<Value>,
}

impl Scores {
    /// Count an evidence item of `signal` in a file of `language`, right or not, in recall or
    /// in precision.
    fn split(&mut self, signal: &str, language: &str, recall: bool, right: bool) {
        for split in [
            self.by_signal.entry(signal.to_owned()).or_default(),
            self.by_language.entry(language.to_owned()).or_default(),
        ] {
            let tally = if recall {
                &mut split.recall
            } else {
                &mut split.precision
            };
            tally.add(right);
        }
    }
}

fn splits(map: &BTreeMap<String, Split>) -> Value {
    let map = map.iter().map(|(name, split)| (name.clone(), split.json()));
    Value::Object(map.collect())
}

/// The language the engine reads `path` in first, lower case: `Language::of` on the path and,
/// as release 0.8.4 reads a file with no known extension, a shebang on the first line of a
/// first hunk whose new side starts at line 1. `none` where no language applies.
fn language(files: &[deep_diff_forge_core::ReviewFile], path: &str) -> String {
    let first_line = files.iter().find(|f| f.path == path);
    let first_line = first_line
        .and_then(|f| f.patch_twin.hunks.first())
        .filter(|h| h.new_start == Some(1))
        .and_then(|h| h.lines.iter().find(|l| l.kind != PatchLineKind::Removed))
        .map(|l| l.text.as_str());
    deep_diff_forge_graph::lexical::Language::of(path, first_line)
        .map_or_else(|| "none".to_owned(), |l| format!("{l:?}").to_lowercase())
}

/// The review of a case's patch, or the parser's reason for refusing it.
fn sealed(bytes: &[u8]) -> Result<SealedReview, String> {
    deep_diff_forge_patch::SealedReview::new(
        bytes,
        deep_diff_forge_patch::InputGuards {
            files: false,
            hunks: false,
        },
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|e| e.to_string())
}

/// The `[high, low]` path pairs under `key` (none when it is absent). A pair is exactly two
/// distinct paths: `[p, p]` can never hold, so declared as a known miss it could never go stale.
fn pairs<'v>(case: &'v Value, key: &str) -> Result<Vec<(&'v str, &'v str)>, EvalError> {
    let Some(list) = case.get(key) else {
        return Ok(Vec::new());
    };
    let list = list
        .as_array()
        .ok_or_else(|| EvalError::Corpus(format!("case {}: {key} is not a list", id(case))))?;
    list.iter()
        .map(|pair| match pair.as_array().map(Vec::as_slice) {
            Some([Value::String(high), Value::String(low)]) if high != low => Ok((&**high, &**low)),
            _ => Err(EvalError::Corpus(format!(
                "case {}: a pair is not two distinct paths",
                id(case)
            ))),
        })
        .collect()
}

fn ranking(review: &SealedReview, case: &Value, scores: &mut Scores) -> Result<(), EvalError> {
    let order: Vec<String> = deep_diff_forge_graph::rank(review.files())
        .into_iter()
        .map(|r| r.path)
        .collect();
    // `high` is among the files ranked above `low` (the pair's paths are distinct).
    let above = |high: &str, low: &str| {
        let at = |p: &str| order.iter().position(|o| o == p);
        match (at(high), at(low)) {
            (Some(_), Some(l)) => Ok(order[..l].iter().any(|o| o == high)),
            _ => Err(EvalError::Corpus(format!(
                "case {}: {high} or {low} is not in the patch",
                id(case)
            ))),
        }
    };
    field(case, "must_outrank")?;
    for (high, low) in pairs(case, "must_outrank")? {
        let right = above(high, low)?;
        scores.ranking_pairs.add(right);
        if !right {
            scores
                .failures
                .push(format!("{}: {high} ranks below {low}", id(case)));
        }
    }
    for (high, low) in pairs(case, "known_miss")? {
        let right = above(high, low)?;
        scores.ranking_pairs.add(right);
        if right {
            scores.failures.push(format!(
                "{}: the known miss {high} above {low} now holds: move it to must_outrank",
                id(case)
            ));
        } else {
            scores
                .declared
                .push(format!("{}: {high} ranks below {low}", id(case)));
        }
    }
    Ok(())
}

/// One evidence item as `(path, signal, side, line)`.
fn item(value: &Value) -> Option<(String, String, String, u64)> {
    Some((
        value["path"].as_str()?.to_owned(),
        value["signal"].as_str()?.to_owned(),
        value["side"].as_str()?.to_owned(),
        value["line"].as_u64()?,
    ))
}

fn items(case: &Value, key: &str) -> Result<Vec<(String, String, String, u64)>, EvalError> {
    match case.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(list)) => list
            .iter()
            .map(|v| {
                item(v).ok_or_else(|| {
                    EvalError::Corpus(format!("case {}: a {key} item is malformed", id(case)))
                })
            })
            .collect(),
        Some(_) => Err(EvalError::Corpus(format!(
            "case {}: {key} is not a list",
            id(case)
        ))),
    }
}

fn evidence(review: &SealedReview, case: &Value, scores: &mut Scores) -> Result<(), EvalError> {
    let expected = items(case, "expect")?;
    let known = items(case, "known_miss")?;
    let false_positives = items(case, "known_false_positive")?;
    let reported: Vec<(String, String, String, u64)> = deep_diff_forge_graph::rank(review.files())
        .iter()
        .flat_map(|r| {
            r.evidence.iter().map(|e| {
                (
                    r.path.clone(),
                    e.signal.label().to_owned(),
                    e.side.label().to_owned(),
                    u64::from(e.line),
                )
            })
        })
        .collect();
    let lang = |path: &str| language(review.files(), path);
    let held: Vec<_> = reported.iter().chain(&expected).chain(&known).collect();
    for signal in held.iter().map(|i| &i.1).collect::<BTreeSet<_>>() {
        scores.by_signal.entry(signal.clone()).or_default().cases += 1;
    }
    for language in held.iter().map(|i| lang(&i.0)).collect::<BTreeSet<_>>() {
        scores.by_language.entry(language).or_default().cases += 1;
    }
    for got in &reported {
        let right = expected.contains(got);
        scores.evidence_precision.add(right);
        scores.split(&got.1, &lang(&got.0), false, right);
        if right {
            continue;
        }
        if false_positives.contains(got) {
            scores
                .declared
                .push(format!("{}: reports {got:?}", id(case)));
        } else {
            scores
                .failures
                .push(format!("{}: unexpected evidence {got:?}", id(case)));
        }
    }
    for want in &expected {
        let found = reported.contains(want);
        scores.evidence_recall.add(found);
        scores.split(&want.1, &lang(&want.0), true, found);
        if !found {
            scores
                .failures
                .push(format!("{}: missed evidence {want:?}", id(case)));
        }
    }
    for miss in &known {
        let found = reported.contains(miss);
        scores.evidence_recall.add(found);
        scores.split(&miss.1, &lang(&miss.0), true, found);
        if found {
            scores.failures.push(format!(
                "{}: a known miss {miss:?} is now found: move it to expect",
                id(case)
            ));
        } else {
            scores.known_misses += 1;
            scores
                .declared
                .push(format!("{}: misses {miss:?}", id(case)));
        }
    }
    for wrong in &false_positives {
        if !reported.contains(wrong) || expected.contains(wrong) {
            scores.failures.push(format!(
                "{}: a known false positive {wrong:?} is not reported, or is expected: remove it",
                id(case)
            ));
        }
    }
    Ok(())
}

fn findings(
    corpus: &Corpus<'_>,
    review: &SealedReview,
    case: &Value,
    scores: &mut Scores,
) -> Result<(), EvalError> {
    let raw = checked(corpus, case, "findings", "findings_sha256")?;
    let raw = String::from_utf8(raw)
        .map_err(|_| EvalError::Encoding(format!("case {}: findings are not UTF-8", id(case))))?;
    let verdict = deep_diff_forge_agent::findings::verify(
        review.files(),
        &review.seal().input_sha256,
        raw.lines(),
    );
    let mut got: Vec<(usize, &str)> = verdict
        .accepted
        .iter()
        .map(|a| (a.index, "accepted"))
        .chain(verdict.refused.iter().map(|r| (r.index, r.reason.label())))
        .collect();
    got.sort_unstable();
    let expected = field(case, "expect")?
        .as_array()
        .ok_or_else(|| EvalError::Corpus(format!("case {}: expect is not a list", id(case))))?;
    for (i, want) in expected.iter().enumerate() {
        let actual = got.get(i).map(|(_, v)| *v);
        let right = actual == want.as_str();
        scores.findings_verdicts.add(right);
        if !right {
            scores.failures.push(format!(
                "{}: finding {i} is {actual:?}, not {want}",
                id(case)
            ));
        }
    }
    if got.len() != expected.len() {
        scores.failures.push(format!(
            "{}: {} verdicts for {} expected",
            id(case),
            got.len(),
            expected.len()
        ));
        scores.findings_verdicts.add(false);
    }
    Ok(())
}

/// Score the corpus in `dir` and return the `deep-diff-forge.eval.v0` receipt.
///
/// # Errors
/// [`EvalError`] when a file is missing or the corpus is malformed, out of date or holds a file
/// no case names.
pub fn run(dir: &Path) -> Result<Value, EvalError> {
    let manifest_bytes = read(dir, "MANIFEST.json", FILE_BYTES)?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| EvalError::Corpus(format!("MANIFEST.json: {e}")))?;
    if manifest["schema"] != "deep-diff-forge.eval-manifest.v0" {
        return Err(EvalError::Corpus(
            "MANIFEST.json is not deep-diff-forge.eval-manifest.v0".into(),
        ));
    }
    let cases = manifest["cases"]
        .as_array()
        .ok_or_else(|| EvalError::Corpus("MANIFEST.json has no cases".into()))?;
    let corpus = Corpus::walk(dir)?;
    let mut ids = BTreeSet::new();
    let mut named = BTreeSet::new();
    let mut kinds = Vec::with_capacity(cases.len());
    for case in cases {
        kinds.push(admit(case, &mut ids)?);
        for key in ["patch", "findings"] {
            named.extend(case[key].as_str());
        }
    }
    if let Some(orphan) = corpus.files.iter().find(|f| !named.contains(f.as_str())) {
        return Err(EvalError::Corpus(format!(
            "{orphan} is in the corpus, but no case names it: add a case or remove the file"
        )));
    }
    let mut scores = Scores::default();
    for (case, kind) in cases.iter().zip(kinds) {
        let review = match sealed(&checked(&corpus, case, "patch", "sha256")?) {
            Ok(review) => review,
            Err(reason) => {
                // Refused, not scored: a failure of the case; its findings file is still checked.
                if kind == "findings" {
                    checked(&corpus, case, "findings", "findings_sha256")?;
                }
                let failure = format!("{}: refused: {reason}", id(case));
                scores.failures.push(failure);
                scores
                    .refused
                    .push(json!({"case": id(case), "reason": reason}));
                continue;
            }
        };
        match kind {
            "ranking" => ranking(&review, case, &mut scores)?,
            "evidence" => evidence(&review, case, &mut scores)?,
            _ => findings(&corpus, &review, case, &mut scores)?,
        }
    }
    Ok(json!({
        "schema": "deep-diff-forge.eval.v0",
        "version": env!("CARGO_PKG_VERSION"),
        "corpus_sha256": deep_diff_forge_core::sha256_hex(&manifest_bytes),
        "cases": cases.len(),
        "metrics": {
            "ranking_pairs": scores.ranking_pairs.json(),
            "evidence_precision": scores.evidence_precision.json(),
            "evidence_recall": scores.evidence_recall.json(),
            "findings_verdicts": scores.findings_verdicts.json(),
        },
        "by_signal": splits(&scores.by_signal),
        "by_language": splits(&scores.by_language),
        "refused": scores.refused,
        "known_misses": scores.known_misses,
        "declared": scores.declared,
        "failures": scores.failures,
    }))
}

#[cfg(test)]
mod tests {
    /// The limits docs/release-notes/0.7.0.md and the refusal messages name.
    #[test]
    fn the_corpus_limits_are_8_mib_a_file_and_64_mib_in_all() {
        assert_eq!(FILE_BYTES, 8 << 20);
        assert_eq!(CORPUS_BYTES, 64 << 20);
    }

    /// Expert circle C5: a case file is read only up to what the corpus may still hold, so the
    /// case files together cannot pass [`CORPUS_BYTES`]; the budget falls by each file read.
    #[test]
    fn case_files_together_are_held_to_the_corpus_budget() {
        let scratch = deep_diff_forge_testkit::Scratch::new("eval-budget");
        let dir = scratch.path().to_owned();
        std::fs::write(dir.join("a"), b"12345").unwrap();
        std::fs::write(dir.join("b"), b"123456").unwrap();
        let corpus = Corpus {
            dir: &dir,
            files: ["a", "b"].iter().map(|f| (*f).to_owned()).collect(),
            remaining: std::cell::Cell::new(10),
        };
        let case = |file: &str, bytes: &[u8]| json!({"id": file, "f": file, "s": deep_diff_forge_core::sha256_hex(bytes)});
        assert_eq!(
            checked(&corpus, &case("a", b"12345"), "f", "s").unwrap(),
            b"12345"
        );
        assert_eq!(corpus.remaining.get(), 5);
        let err = checked(&corpus, &case("b", b"123456"), "f", "s").unwrap_err();
        assert!(
            matches!(&err, EvalError::Corpus(m) if m.contains("more than 5 bytes")),
            "{err}"
        );
    }

    use super::*;

    #[test]
    fn a_tally_is_parts_per_million() {
        let mut t = Tally::default();
        assert_eq!(t.ppm(), 1_000_000, "nothing to miss is all right");
        t.add(true);
        t.add(false);
        t.add(true);
        assert_eq!((t.right, t.total, t.ppm()), (2, 3, 666_666));
        assert_eq!(t.json(), json!({"right": 2, "total": 3, "ppm": 666_666}));
    }

    #[test]
    fn an_evidence_item_needs_all_four_fields() {
        assert_eq!(
            item(&json!({"path": "a", "signal": "s", "side": "new", "line": 3})),
            Some(("a".into(), "s".into(), "new".into(), 3))
        );
        assert_eq!(
            item(&json!({"path": "a", "signal": "s", "side": "new"})),
            None
        );
    }
}
