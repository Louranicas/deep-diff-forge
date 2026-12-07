// Module index: docs/reference/commands.md#review-a-change
//! `--rank --fail-on LIST` (F7.i): a gate on the ranking. The list names classes (`security`,
//! `integrity`, `shape`) and labels of `schema signals`. The verdict reads each ranked file's
//! `signals[]` (never its evidence rows, so a label with no row, or one whose rows were cut, still
//! counts) and its `evidence_truncated` bit, whatever the list. It is decided before the document
//! is written and leaves through the one door to exit 7 ([`crate::refusal`]); the document is the
//! one the run without the flag prints.
//!
//! Since 0.11.2 (register KI-029, KI-350) it also refuses a file whose content the product did
//! not read ([`Unread`]: a binary section no text of which was read, a submodule pointer, a rename
//! or copy at 100 %), when the list names a class or a label of class security or integrity:
//! those labels are read from content, so their absence on such a file says nothing.
//! `--accept-unread KINDS` accepts the named kinds, which are then a `note:` on stderr.

use crate::hook::shown_path;
use deep_diff_forge_core::{FileStatus, ReviewFile, display_safe, exit};
use deep_diff_forge_graph::{
    MAX_EVIDENCE_PER_FILE, RankedFile, SignalClass, SignalFacts, vocabulary,
};

/// The most files one refusal names, one line each; the rest are counted in one line.
const FILES_NAMED: usize = 32;

/// Whether a gate refuses a file whose content was not read, unless `--accept-unread` names its
/// kind (KI-029, KI-350). This is the one place the default is kept: `false` accepts every kind,
/// as `--accept-unread binary,submodule,renamed` does, and the files are still named in a `note:`.
/// The owner may turn it round before the tag; the CHANGELOG and `docs/reference/diagnostics.md`
/// state the default.
const UNREAD_REFUSES: bool = true;

/// Why the product did not read a file's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// A binary section no text of which was read: on stdin every binary section; from Git one
    /// whose binary block still stands and whose reading of stray text has no hunks, whatever
    /// `diff_suppressed` says (a file under a `diff` attribute that Git's text reading replaced
    /// has no binary block left and is read). Round 1 of review, F4: an attribute-covered image or
    /// a script drowned in bytes that are not text under `-diff` was counted as read.
    Binary,
    /// A submodule pointer (mode 160000): the commit it names is not read.
    Submodule,
    /// A rename or copy at 100 % similarity, or with no hunks and no binary block (no similarity
    /// line given): the patch holds none of the content it brings under the new path.
    Renamed,
}

impl Unread {
    /// The kinds, in the order `--accept-unread` names them.
    const ALL: [Self; 3] = [Self::Binary, Self::Submodule, Self::Renamed];

    /// The kind's name in `--accept-unread`.
    fn name(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Submodule => "submodule",
            Self::Renamed => "renamed",
        }
    }

    /// What a file's line says after its path.
    fn said(self) -> &'static str {
        match self {
            Self::Binary => "binary: not read",
            Self::Submodule => "submodule: not read",
            Self::Renamed => "renamed whole: not read",
        }
    }

    /// What makes the product read a file of this kind.
    fn remedy(self) -> &'static str {
        match self {
            Self::Binary => {
                "For a binary, give the change as a Git selection (--git-range, --git-staged, --git-working-tree), where a binary is read again as text when it is text; one that is still not read is for a person to review."
            }
            Self::Submodule => {
                "Review a submodule range in its own repository, then explicitly accept the pointer in the parent if appropriate."
            }
            Self::Renamed => {
                "For a text move, generate the patch between the same revisions with git diff --no-renames BASE HEAD. An expanded binary may still need binary review."
            }
        }
    }

    /// The kind of `file`, when its content was not read; `None` when it was, or when nothing is
    /// added (a deletion: what it removes is judged by `deleted_file`).
    pub(crate) fn of(file: &ReviewFile) -> Option<Self> {
        if file.status == FileStatus::Deleted {
            return None;
        }
        let twin = &file.patch_twin;
        let says = |line: &str| twin.metadata.iter().any(|m| m == line);
        let begins = |prefix: &str| twin.metadata.iter().any(|m| m.starts_with(prefix));
        let moved = begins("rename from ") || begins("copy from ");
        // At 100 %, or with no hunks and no binary block (a producer that writes no similarity
        // line: round 1 of review, F5), the section holds none of the content it moves.
        if moved && (says("similarity index 100%") || (twin.hunks.is_empty() && !twin.is_binary()))
        {
            return Some(Self::Renamed);
        }
        let gitlink = twin.metadata.iter().any(|m| {
            (m.starts_with("index ") && m.ends_with(" 160000"))
                || m == "new file mode 160000"
                || m == "new mode 160000"
        });
        if gitlink {
            return Some(Self::Submodule);
        }
        if !twin.is_binary() {
            return None;
        }
        // A binary block that still stands: read only through a reading of stray text with
        // hunks. (`diff_suppressed` names why Git called the file binary, not that its text was
        // read: where the text reading replaced the block, `is_binary` is false above.)
        let read = twin
            .stray_text
            .as_ref()
            .is_some_and(|hunks| !hunks.is_empty());
        (!read).then_some(Self::Binary)
    }
}

/// The kinds `--accept-unread LIST` names, or the first token that is not one (an empty one too).
pub(crate) fn accepted_kinds(list: &str) -> Result<Vec<Unread>, String> {
    list.split(',')
        .map(|token| {
            Unread::ALL
                .into_iter()
                .find(|kind| kind.name() == token)
                .ok_or_else(|| token.to_owned())
        })
        .collect()
}

/// [`accepted_kinds`], or exit 2 naming the token.
pub(crate) fn accepted_kinds_or_exit(list: &str) -> Vec<Unread> {
    accepted_kinds(list).unwrap_or_else(|token| {
        let shown = if token.is_empty() {
            "\"\"".to_owned()
        } else {
            display_safe(&token).into_owned()
        };
        eprintln!(
            "error: --accept-unread: unknown kind: {shown} (the kinds are binary, submodule, renamed)"
        );
        std::process::exit(exit::USAGE);
    })
}

/// A `--fail-on` list whose every token is a class or a label.
pub(crate) struct FailOn {
    /// The tokens as given, in order: the reason line repeats them, and they hold no input text.
    tokens: Vec<String>,
    /// The labels the tokens select.
    labels: Vec<&'static str>,
    /// A token is a class, or a label of class security or integrity (read from content): a file
    /// whose content was not read is then refused ([`Unread`]).
    reads_content: bool,
}

impl FailOn {
    /// The list `list`, or the first token that is neither a class nor a label (an empty one too).
    fn parse(list: &str) -> Result<Self, String> {
        let known = vocabulary();
        let mut fail_on = Self {
            tokens: Vec::new(),
            labels: Vec::new(),
            reads_content: false,
        };
        for token in list.split(',') {
            let selected: Vec<&'static str> = known
                .iter()
                .filter(|facts| facts.class.label() == token || facts.label() == token)
                .map(SignalFacts::label)
                .collect();
            if selected.is_empty() {
                return Err(token.to_owned());
            }
            let class = known.iter().any(|facts| facts.class.label() == token);
            let content = known.iter().any(|facts| {
                facts.label() == token
                    && matches!(facts.class, SignalClass::Security | SignalClass::Integrity)
            });
            fail_on.reads_content |= class || content;
            fail_on.tokens.push(token.to_owned());
            fail_on.labels.extend(selected);
        }
        Ok(fail_on)
    }

    /// The list `list`, or exit 2 naming the first token that is neither a class nor a label.
    pub(crate) fn parse_or_exit(list: &str) -> Self {
        Self::parse(list).unwrap_or_else(|token| {
            let shown = if token.is_empty() {
                "\"\"".to_owned()
            } else {
                display_safe(&token).into_owned()
            };
            eprintln!(
                "error: --fail-on: unknown class or label: {shown} (deep-diff-forge schema signals lists them)"
            );
            std::process::exit(exit::USAGE);
        })
    }

    /// Record with the one door the refusals that hold for `ranked`, before its document is
    /// written: `fail_on_label` when a file's `signals[]` holds a selected label,
    /// `fail_on_truncated` when a file's evidence list was cut, and `fail_on_unread` when the list
    /// reads content and a file of `files` was not read in a kind `accepted` does not name (those
    /// it names are written now as a `note:`). Each reason names its files.
    pub(crate) fn decide(&self, ranked: &[RankedFile], files: &[ReviewFile], accepted: &[Unread]) {
        let carrying: Vec<(&str, String)> = ranked
            .iter()
            .filter_map(|file| {
                let labels: Vec<&str> = file
                    .signals
                    .iter()
                    .map(|signal| signal.label())
                    .filter(|label| self.labels.contains(label))
                    .collect();
                (!labels.is_empty()).then(|| (file.path.as_str(), labels.join(", ")))
            })
            .collect();
        let cut: Vec<(&str, String)> = ranked
            .iter()
            .filter(|file| file.evidence_truncated)
            .map(|file| (file.path.as_str(), "evidence_truncated".to_owned()))
            .collect();
        let mut reasons = Vec::new();
        if !carrying.is_empty() {
            let text = format!(
                "{} files carry a label of {}",
                carrying.len(),
                self.tokens.join(",")
            );
            reasons.push((exit::refusal("fail_on_label"), text, named(&carrying)));
        }
        if !cut.is_empty() {
            let text = format!(
                "the evidence of {} files was cut at {MAX_EVIDENCE_PER_FILE} rows",
                cut.len()
            );
            reasons.push((exit::refusal("fail_on_truncated"), text, named(&cut)));
        }
        if self.reads_content {
            let unread = unread_files(files);
            let (noted, refused): (Vec<_>, Vec<_>) = unread
                .into_iter()
                .partition(|(_, kind)| !UNREAD_REFUSES || accepted.contains(kind));
            if !noted.is_empty() {
                let mut lines = vec![format!(
                    "note: {} files were not read and are accepted (--accept-unread)",
                    noted.len()
                )];
                lines.extend(
                    named_unread(&noted)
                        .into_iter()
                        .map(|line| format!("  {line}")),
                );
                eprintln!("{}", lines.join("\n"));
            }
            if !refused.is_empty() {
                let text = format!(
                    "{} files were not read, so {} cannot say what they hold",
                    refused.len(),
                    self.tokens.join(",")
                );
                let mut lines = named_unread(&refused);
                lines.push(remedies(&refused));
                reasons.push((exit::refusal("fail_on_unread"), text, lines));
            }
        }
        crate::refusal::pending_with(&reasons);
    }
}

/// The files of `files` whose content was not read, each with its kind ([`Unread::of`]), in
/// their order: what the command line's rule refuses and what a hook's stop holds for a person
/// (lane HOOKS of 0.11.3, register KI-353): one reader for both.
pub(crate) fn unread_files(files: &[ReviewFile]) -> Vec<(&str, Unread)> {
    files
        .iter()
        .filter_map(|file| Unread::of(file).map(|kind| (file.path.as_str(), kind)))
        .collect()
}

/// What a hook's stop says of the unread files `files` (none of the command line's switches):
/// one line a file with its kind's words, past [`FILES_NAMED`] the rest counted, then what makes
/// the product read each kind named ([`Unread::remedy`]).
pub(crate) fn unread_lines(files: &[(&str, Unread)]) -> Vec<String> {
    let mut lines = named_unread(files);
    lines.push(kind_remedies(files));
    lines
}

/// How many files the lines of [`unread_lines`] name: one a line, and the number the line that
/// counts the rest gives.
pub(crate) fn unread_count(lines: &[String]) -> usize {
    let Some((_, files)) = lines.split_last() else {
        return 0;
    };
    files
        .iter()
        .map(|line| {
            line.strip_prefix("and ")
                .and_then(|rest| rest.strip_suffix(" more files"))
                .and_then(|count| count.parse().ok())
                .unwrap_or(1)
        })
        .sum()
}

/// [`named`] for unread files: each with its kind's words.
fn named_unread(files: &[(&str, Unread)]) -> Vec<String> {
    let files: Vec<(&str, String)> = files
        .iter()
        .map(|(path, kind)| (*path, kind.said().to_owned()))
        .collect();
    named(&files)
}

/// The closing line of a `fail_on_unread` refusal: what makes the product read each kind named,
/// and the switch that accepts them.
fn remedies(files: &[(&str, Unread)]) -> String {
    let names: Vec<&str> = kinds_of(files).iter().map(|kind| kind.name()).collect();
    format!(
        "{} Or accept them: --accept-unread {}",
        kind_remedies(files),
        names.join(",")
    )
}

/// The kinds among `files`, in the order `--accept-unread` names them.
fn kinds_of(files: &[(&str, Unread)]) -> Vec<Unread> {
    Unread::ALL
        .into_iter()
        .filter(|kind| files.iter().any(|(_, k)| k == kind))
        .collect()
}

/// What makes the product read each kind among `files` ([`Unread::remedy`]), one sentence each.
fn kind_remedies(files: &[(&str, Unread)]) -> String {
    let read: Vec<&str> = kinds_of(files).iter().map(|kind| kind.remedy()).collect();
    read.join(" ")
}

/// One line per file, its path as a message shows it (quoted, escaped, cut in the middle), then
/// what the reason found in it; past [`FILES_NAMED`], one line counts the rest.
fn named(files: &[(&str, String)]) -> Vec<String> {
    let mut lines: Vec<String> = files
        .iter()
        .take(FILES_NAMED)
        .map(|(path, found)| format!("{}: {found}", shown_path(path)))
        .collect();
    if files.len() > FILES_NAMED {
        lines.push(format!("and {} more files", files.len() - FILES_NAMED));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_a_class_or_a_label() {
        let fail_on = FailOn::parse("security,new_file,security").unwrap();
        assert!(fail_on.labels.contains(&"unsafe_added") && fail_on.labels.contains(&"new_file"));
        assert!(!fail_on.labels.contains(&"test_removed"));
        assert_eq!(fail_on.tokens.join(","), "security,new_file,security");
        for bad in [
            "",
            "security,",
            "Security",
            " shape",
            "evidence_truncated",
            "unsafe",
        ] {
            assert!(FailOn::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_kind_list_names_kinds_only() {
        assert_eq!(
            accepted_kinds("renamed,binary").unwrap(),
            [Unread::Renamed, Unread::Binary]
        );
        for bad in ["", "binary,", "Binary", "all", " binary", "image"] {
            assert!(accepted_kinds(bad).is_err(), "{bad:?}");
        }
    }

    /// A list reads content when a token is a class or a security or integrity label; a list of
    /// shape labels alone does not.
    #[test]
    fn a_list_reads_content_through_a_class_or_a_content_label() {
        for list in [
            "shape",
            "security",
            "integrity",
            "unsafe_added",
            "test_removed",
            "new_file,shape",
        ] {
            assert!(FailOn::parse(list).unwrap().reads_content, "{list}");
        }
        for list in ["new_file", "binary_change,large_change"] {
            assert!(!FailOn::parse(list).unwrap().reads_content, "{list}");
        }
    }

    /// The default is to refuse; the owner's switch is this one constant.
    #[test]
    fn an_unread_file_is_refused_by_default() {
        const { assert!(UNREAD_REFUSES) };
    }

    /// Each kind from a parsed patch; what is read, or adds nothing, is not unread.
    #[test]
    fn the_kinds_of_unread_files() {
        let kind = |patch: &str| {
            let files = deep_diff_forge_patch::parse(patch).unwrap();
            assert_eq!(files.len(), 1, "{patch}");
            Unread::of(&files[0])
        };
        let binary = "diff --git a/x.rs b/x.rs\nindex 1111111..2222222 100644\nBinary files a/x.rs and b/x.rs differ\n";
        assert_eq!(kind(binary), Some(Unread::Binary));
        let added = "diff --git a/i.png b/i.png\nnew file mode 100644\nindex 0000000..2222222\nBinary files /dev/null and b/i.png differ\n";
        assert_eq!(kind(added), Some(Unread::Binary));
        let deleted = "diff --git a/i.png b/i.png\ndeleted file mode 100644\nindex 2222222..0000000\nBinary files a/i.png and /dev/null differ\n";
        assert_eq!(kind(deleted), None);
        let submodule = "diff --git a/sub b/sub\nindex 1111111..2222222 160000\n--- a/sub\n+++ b/sub\n@@ -1 +1 @@\n-Subproject commit 1111111111111111111111111111111111111111\n+Subproject commit 2222222222222222222222222222222222222222\n";
        assert_eq!(kind(submodule), Some(Unread::Submodule));
        let new_submodule = "diff --git a/sub b/sub\nnew file mode 160000\nindex 0000000..2222222\n--- /dev/null\n+++ b/sub\n@@ -0,0 +1 @@\n+Subproject commit 2222222222222222222222222222222222222222\n";
        assert_eq!(kind(new_submodule), Some(Unread::Submodule));
        let renamed =
            "diff --git a/a.rs b/b.rs\nsimilarity index 100%\nrename from a.rs\nrename to b.rs\n";
        assert_eq!(kind(renamed), Some(Unread::Renamed));
        let copied =
            "diff --git a/a.rs b/b.rs\nsimilarity index 100%\ncopy from a.rs\ncopy to b.rs\n";
        assert_eq!(kind(copied), Some(Unread::Renamed));
        // Round 1 of review, F5: no similarity line and no hunks.
        let bare = "diff --git a/a.rs b/.github/workflows/ci.yml\nrename from a.rs\nrename to .github/workflows/ci.yml\n";
        assert_eq!(kind(bare), Some(Unread::Renamed));
        let bare_copy = "diff --git a/a.rs b/c.rs\ncopy from a.rs\ncopy to c.rs\n";
        assert_eq!(kind(bare_copy), Some(Unread::Renamed));
        let edited = "diff --git a/a.rs b/b.rs\nsimilarity index 90%\nrename from a.rs\nrename to b.rs\n--- a/a.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(kind(edited), None);
        let mode = "diff --git a/r.sh b/r.sh\nold mode 100644\nnew mode 100755\n";
        assert_eq!(kind(mode), None);
        let text = "--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(kind(text), None);
    }

    #[test]
    fn past_the_named_files_the_rest_are_counted() {
        let files: Vec<(&str, String)> = (0..34).map(|_| ("a", "new_file".to_owned())).collect();
        let lines = named(&files);
        assert_eq!(lines.len(), FILES_NAMED + 1);
        assert_eq!(lines[0], "\"a\": new_file");
        assert_eq!(lines[FILES_NAMED], "and 2 more files");
    }
}
