// DDF lane DS (2026-12-02): a session's retained size is the parsed patch payload it holds, every
// field counted. Design/status: docs/OPERATIONS_AND_DAEMON.md#concurrency
//! The parsed patch payload a session holds, as estimated here: what the session table weighs
//! against its 128 MiB budget and what `daemon.health` reports as `retained_bytes`.
//!
//! Every type of the parsed model is taken apart field by field with no `..`, so a field added to
//! any of them stops the build here until it is counted (or shown to hold no heap). Before 0.11.2
//! the estimate skipped a binary patch's body and a hunk's heading: 64 sessions of a 66.9 MB binary
//! patch reported 67,520 bytes while the daemon held 6.3 GB (lane DS, DS-1). The count is of the
//! bytes the model's vectors and strings hold by capacity. Not counted: the session's id, its
//! table entry and the table's own storage (at most 64 entries), the allocator's bookkeeping per
//! block, and a reader still holding a session the table has evicted; an empty patch's session
//! reports 0. A test makes each field hold more and requires the estimate to grow by as much.

use deep_diff_forge_core::{
    DiffStrategy, FallbackReason, FileStatus, ParseStatus, PatchHunk, PatchLine, PatchTwin,
    PlannerDecision, ReviewFile, SemanticSpan, SemanticTwin,
};

/// The heap bytes `files` holds: its own buffer and everything every file holds.
#[must_use]
pub fn estimated_session_bytes(files: &Vec<ReviewFile>) -> usize {
    files.iter().fold(buffer(files), |total, file| {
        total.saturating_add(file_bytes(file))
    })
}

/// The bytes of a vector's buffer (its capacity, not its length).
fn buffer<T>(items: &Vec<T>) -> usize {
    items.capacity().saturating_mul(std::mem::size_of::<T>())
}

/// A vector of strings: its buffer and each string's.
fn strings(items: &Vec<String>) -> usize {
    items
        .iter()
        .fold(buffer(items), |total, s| total.saturating_add(s.capacity()))
}

fn file_bytes(file: &ReviewFile) -> usize {
    let ReviewFile {
        path,
        status,
        patch_twin,
        semantic_twin,
        planner,
    } = file;
    let PatchTwin {
        binary_body,
        hunks: patch_hunks,
        metadata,
        lossy_lines: _,
        diff_suppressed: _,
        stray_text,
    } = patch_twin;
    let PlannerDecision {
        strategy,
        fallback,
        notes,
    } = planner;
    [
        path.capacity(),
        status_bytes(*status),
        strings(binary_body),
        hunks(patch_hunks),
        strings(metadata),
        stray_text.as_ref().map_or(0, hunks),
        semantic_twin.as_ref().map_or(0, semantic_bytes),
        strategy_bytes(*strategy),
        fallback.as_ref().map_or(0, fallback_bytes),
        strings(notes),
    ]
    .into_iter()
    .fold(0usize, usize::saturating_add)
}

fn hunks(items: &Vec<PatchHunk>) -> usize {
    items.iter().fold(buffer(items), |total, hunk| {
        let PatchHunk {
            id: _,
            old_start: _,
            new_start: _,
            section,
            lines,
        } = hunk;
        let held = lines.iter().fold(buffer(lines), |total, line| {
            let PatchLine {
                no_newline: _,
                lossy: _,
                kind: _,
                old_line: _,
                new_line: _,
                text,
            } = line;
            total.saturating_add(text.capacity())
        });
        total
            .saturating_add(section.as_ref().map_or(0, String::capacity))
            .saturating_add(held)
    })
}

fn semantic_bytes(twin: &SemanticTwin) -> usize {
    let SemanticTwin {
        language,
        parse_status,
        spans,
    } = twin;
    let in_spans = spans.iter().fold(0usize, |total, span| {
        // Plain data: ids, a kind and two ranges.
        let SemanticSpan {
            id: _,
            hunk_id: _,
            kind: _,
            old_range: _,
            new_range: _,
        } = span;
        total
    });
    let status = match parse_status {
        ParseStatus::Parsed | ParseStatus::ParsedWithErrors { errors: _ } => 0,
        ParseStatus::Fallback { reason } => fallback_bytes(reason),
    };
    language
        .capacity()
        .saturating_add(buffer(spans))
        .saturating_add(in_spans)
        .saturating_add(status)
}

/// Unit variants: no heap. Matched in full, so a variant that carries data must be counted here.
fn fallback_bytes(reason: &FallbackReason) -> usize {
    match reason {
        FallbackReason::UnsupportedLanguage
        | FallbackReason::ParseErrorsExceeded
        | FallbackReason::ByteBudgetExceeded
        | FallbackReason::NodeBudgetExceeded
        | FallbackReason::TimeBudgetExceeded
        | FallbackReason::BinaryInput
        | FallbackReason::InvalidPatch => 0,
    }
}

/// `Copy` types hold no heap; these assert it of the remaining field types.
const fn status_bytes(_: FileStatus) -> usize {
    0
}

const fn strategy_bytes(_: DiffStrategy) -> usize {
    0
}

const _: () = {
    const fn plain<T: Copy>() {}
    plain::<FileStatus>();
    plain::<DiffStrategy>();
    plain::<deep_diff_forge_core::DiffSuppression>();
    plain::<deep_diff_forge_core::PatchLineKind>();
    plain::<deep_diff_forge_core::HunkId>();
    plain::<deep_diff_forge_core::SemanticSpanId>();
    plain::<deep_diff_forge_core::SemanticChangeKind>();
    plain::<deep_diff_forge_core::TextRange>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use deep_diff_forge_core::{
        DiffSuppression, HunkId, PatchLineKind, SemanticChangeKind, SemanticSpanId, TextRange,
    };

    fn hunk(section: Option<&str>, lines: &[&str]) -> PatchHunk {
        PatchHunk {
            id: HunkId(0),
            old_start: Some(1),
            new_start: Some(1),
            section: section.map(str::to_owned),
            lines: lines
                .iter()
                .map(|text| PatchLine {
                    no_newline: false,
                    lossy: false,
                    kind: PatchLineKind::Added,
                    old_line: None,
                    new_line: Some(1),
                    text: (*text).to_owned(),
                })
                .collect(),
        }
    }

    /// A file in which every field that can hold heap holds some.
    fn every_field_held() -> ReviewFile {
        ReviewFile {
            path: "src/every/field.rs".to_owned(),
            status: FileStatus::Modified,
            patch_twin: PatchTwin {
                binary_body: vec!["literal 3".to_owned()],
                hunks: vec![hunk(Some("fn heading()"), &["a", "bb"])],
                metadata: vec!["index 0000000..1111111 100644".to_owned()],
                lossy_lines: 0,
                diff_suppressed: Some(DiffSuppression::Content),
                stray_text: Some(vec![hunk(Some("stray"), &["x"])]),
            },
            semantic_twin: Some(SemanticTwin {
                language: "rust".to_owned(),
                parse_status: ParseStatus::Parsed,
                spans: vec![SemanticSpan {
                    id: SemanticSpanId(1),
                    hunk_id: HunkId(0),
                    kind: SemanticChangeKind::ModifiedNode,
                    old_range: Some(TextRange {
                        start_byte: 0,
                        end_byte: 1,
                        start_line: 1,
                        end_line: 1,
                    }),
                    new_range: None,
                }],
            }),
            planner: PlannerDecision {
                strategy: DiffStrategy::Line,
                fallback: None,
                notes: vec!["a note".to_owned()],
            },
        }
    }

    const MORE: usize = 10_000;

    /// DS-1: each field that holds heap is in the estimate. Each change below makes one field hold
    /// `MORE` bytes more (a string grown, or one more string of that size); the estimate must grow
    /// by at least that much. Before lane DS, `binary_body`, `section` and `stray_text` did not move
    /// it (64 sessions of a 66.9 MB binary patch were estimated at 67,520 bytes).
    #[test]
    fn every_field_that_holds_heap_is_in_the_estimate() {
        type Change = fn(&mut ReviewFile, String);
        let more = || "m".repeat(MORE);
        let changes: [(&str, Change); 12] = [
            ("path", |f, s| f.path.push_str(&s)),
            ("binary_body", |f, s| f.patch_twin.binary_body.push(s)),
            ("hunks", |f, s| f.patch_twin.hunks.push(hunk(None, &[&s]))),
            ("hunks.section", |f, s| {
                f.patch_twin.hunks[0].section.as_mut().unwrap().push_str(&s);
            }),
            ("hunks.lines.text", |f, s| {
                f.patch_twin.hunks[0].lines[0].text.push_str(&s);
            }),
            ("metadata", |f, s| f.patch_twin.metadata.push(s)),
            ("stray_text", |f, s| {
                f.patch_twin.stray_text.as_mut().unwrap()[0].lines[0]
                    .text
                    .push_str(&s);
            }),
            ("stray_text.section", |f, s| {
                f.patch_twin.stray_text.as_mut().unwrap()[0]
                    .section
                    .as_mut()
                    .unwrap()
                    .push_str(&s);
            }),
            ("semantic_twin.language", |f, s| {
                f.semantic_twin.as_mut().unwrap().language.push_str(&s);
            }),
            ("semantic_twin.spans", |f, s| {
                let spans = &mut f.semantic_twin.as_mut().unwrap().spans;
                let span = spans[0].clone();
                spans.reserve_exact(s.len() / std::mem::size_of::<SemanticSpan>() + 1);
                spans.push(span);
            }),
            ("planner.notes", |f, s| f.planner.notes.push(s)),
            ("files", |_, _| {}),
        ];
        let base = vec![every_field_held()];
        let before = estimated_session_bytes(&base);
        for (field, change) in changes {
            let mut files = base.clone();
            if field == "files" {
                files.reserve_exact(MORE / std::mem::size_of::<ReviewFile>() + 1);
            } else {
                change(&mut files[0], more());
            }
            let after = estimated_session_bytes(&files);
            assert!(
                after >= before + MORE,
                "{field}: holding {MORE} bytes more moved the estimate from {before} to {after}"
            );
        }
    }

    /// DS-1 from the parser: the audit's fixture at small scale. A binary patch's body is most of
    /// what its session holds; before lane DS a 2,000-line body was estimated at about 1 KB.
    #[test]
    fn a_parsed_binary_body_is_in_the_estimate() {
        let data = format!("z{}", "0".repeat(65));
        let body = vec![data.as_str(); 2000].join("\n");
        let patch = format!(
            "diff --git a/b.bin b/b.bin\nnew file mode 100644\nindex 0000000..1111111\nGIT binary patch\nliteral 52\n{body}\n\n"
        );
        let files = deep_diff_forge_patch::parse(&patch).expect("parses");
        assert!(
            estimated_session_bytes(&files) >= 2000 * (66 + std::mem::size_of::<String>()),
            "{}",
            estimated_session_bytes(&files)
        );
    }
}
