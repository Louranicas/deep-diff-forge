//! What `highlight` prints (KI-425): the text for stdout and, when colour was requested or
//! selected and the parse was cut by its time budget, one note for stderr.

use deep_diff_forge_syntax::{HighlightOutcome, Language, display_safe_lines, to_ansi};

/// The one stderr line `highlight` writes when colour was requested or selected and the parse
/// was cut by its time budget (the security reader's wording,
/// `tests2-review/vesper-answer-1-findings.md` section 3). It carries no source text and no path.
pub(crate) const TIME_BUDGET_NOTE: &str = "note: syntax highlighting was unavailable (parse time budget exceeded); showing terminal-safe uncoloured text";

/// Whether colour is on: `--no-color` wins, then `--color`, then whether stdout is a terminal.
pub(crate) fn color_selected(opts: &[String], stdout_is_terminal: bool) -> bool {
    if opts.iter().any(|a| a == "--no-color") {
        false
    } else if opts.iter().any(|a| a == "--color") {
        true
    } else {
        stdout_is_terminal
    }
}

/// What `highlight` prints for `source`: the text for stdout, and the note for stderr when one
/// is owed. Without colour `check` is not called (nothing is parsed) and nothing is noted. Either
/// way the text is terminal-safe: the source goes through the control-character sanitiser, and
/// the only escapes added are the fixed SGR colour codes.
pub(crate) fn render(
    language: Language,
    source: &str,
    color: bool,
    check: impl FnOnce(Language, &str) -> HighlightOutcome,
) -> (String, Option<&'static str>) {
    if !color {
        // Line feeds stay line breaks without colour too (bug hunt 2026-10-28, H4-01: the first
        // fix covered only the coloured path, so piped output was still one line).
        return (display_safe_lines(source), None);
    }
    match check(language, source) {
        HighlightOutcome::Highlighted(spans) if !spans.is_empty() => {
            (to_ansi(source, &spans), None)
        }
        HighlightOutcome::TimeBudgetExceeded => {
            (display_safe_lines(source), Some(TIME_BUDGET_NOTE))
        }
        // Every other cause prints what it printed before the note existed: the plain text and
        // no word. Whether one gets a note of its own is a later ruling.
        HighlightOutcome::Highlighted(_)
        | HighlightOutcome::UnsupportedLanguage
        | HighlightOutcome::ByteBudgetExceeded
        | HighlightOutcome::NodeBudgetExceeded
        | HighlightOutcome::DepthLimitExceeded
        | HighlightOutcome::QueryUnavailable => (display_safe_lines(source), None),
    }
}

#[cfg(test)]
mod tests {
    use super::{TIME_BUDGET_NOTE, color_selected, render};
    use deep_diff_forge_syntax::{
        HighlightOutcome, Language, display_safe_lines, highlight_checked,
        highlight_checked_with_clock, highlight_to_ansi,
    };
    use std::cell::Cell;
    use std::time::Duration;

    /// Rust long enough to reach several of the parse's progress checks, with an `ESC` in a
    /// comment that must come out escaped.
    fn source() -> String {
        "fn a() -> u32 { 1 }\n// \u{1b}[2J\n".repeat(20)
    }

    fn opts(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    /// A clock that reads as if the process had been stopped past every deadline, counting its
    /// readings: the injected clock of `highlight_checked_with_clock`, read only at the parse's
    /// progress checks.
    fn stalled(reads: &Cell<u32>) -> impl FnMut() -> Duration + '_ {
        move || {
            reads.set(reads.get() + 1);
            Duration::MAX
        }
    }

    /// KI-425, forced colour and a parse cut by its time budget: the text is the complete
    /// terminal-safe plain source (the same bytes `--no-color` prints) and stderr gets exactly
    /// the one note. `highlight` then returns and the process exits 0 (no other exit on this path).
    #[test]
    fn forced_colour_parse_timeout_prints_the_plain_source_and_one_note() {
        let source = source();
        let reads = Cell::new(0);
        let color = color_selected(&opts(&["--color"]), false);
        let (text, note) = render(Language::Rust, &source, color, |language, source| {
            highlight_checked_with_clock(language, source, &mut stalled(&reads))
        });
        assert!(reads.get() > 0, "the stalled clock was never read");
        assert_eq!(
            note,
            Some(TIME_BUDGET_NOTE),
            "forced colour, parse cut: stderr must carry the one note"
        );
        assert_eq!(
            TIME_BUDGET_NOTE,
            "note: syntax highlighting was unavailable (parse time budget exceeded); showing terminal-safe uncoloured text"
        );
        assert!(!TIME_BUDGET_NOTE.contains('\n'));
        assert_eq!(text, display_safe_lines(&source));
        assert_eq!(
            text,
            render(Language::Rust, &source, false, |_, _| unreachable!()).0
        );
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert_eq!(text.matches("\\x1b[2J").count(), 20);
        assert_eq!(text.lines().count(), source.lines().count());
    }

    /// Colour selected by a terminal (no flag) is colour selected: the same note.
    #[test]
    fn the_terminal_default_gets_the_same_note() {
        let source = source();
        let reads = Cell::new(0);
        let color = color_selected(&[], true);
        let (text, note) = render(Language::Rust, &source, color, |language, source| {
            highlight_checked_with_clock(language, source, &mut stalled(&reads))
        });
        assert!(reads.get() > 0, "the stalled clock was never read");
        assert_eq!(
            (text, note),
            (display_safe_lines(&source), Some(TIME_BUDGET_NOTE))
        );
        assert!(!color_selected(&[], false));
        assert!(!color_selected(&opts(&["--no-color", "--color"]), true));
        assert!(!color_selected(&opts(&["--color", "--no-color"]), true));
    }

    /// Unstalled forced colour: ANSI output, the same as before the note existed, and no note.
    #[test]
    fn unstalled_forced_colour_is_coloured_and_notes_nothing() {
        let source = source();
        let (text, note) = render(Language::Rust, &source, true, highlight_checked);
        assert_eq!(note, None, "unstalled forced colour: no note");
        assert!(text.contains("\u{1b}["), "{text:?}");
        assert_eq!(text, highlight_to_ansi(Language::Rust, &source));
    }

    /// `--no-color` neither parses nor notes: the checker is never called, the stalled clock is
    /// never read, and the text is the same safe plain text the cut parse prints.
    #[test]
    fn no_color_neither_parses_nor_notes() {
        let source = source();
        let reads = Cell::new(0);
        let called = Cell::new(false);
        let color = color_selected(&opts(&["--no-color"]), true);
        let (text, note) = render(Language::Rust, &source, color, |language, source| {
            called.set(true);
            highlight_checked_with_clock(language, source, &mut stalled(&reads))
        });
        assert_eq!(note, None, "--no-color: no note");
        assert!(!called.get(), "--no-color: no parse");
        assert_eq!(reads.get(), 0, "--no-color: no parse");
        assert_eq!(text, display_safe_lines(&source));
    }

    /// Every other cause prints with colour on exactly what it printed before the note existed
    /// (`highlight_to_ansi`, the plain text) and notes nothing: unsupported language, the byte,
    /// node and depth bounds, an unavailable query and a legitimately empty result.
    #[test]
    fn every_other_cause_prints_what_it_printed_before_and_notes_nothing() {
        let source = source();
        for outcome in [
            HighlightOutcome::Highlighted(Vec::new()),
            HighlightOutcome::UnsupportedLanguage,
            HighlightOutcome::ByteBudgetExceeded,
            HighlightOutcome::NodeBudgetExceeded,
            HighlightOutcome::DepthLimitExceeded,
            HighlightOutcome::QueryUnavailable,
        ] {
            let label = format!("{outcome:?}");
            assert_eq!(
                render(Language::Rust, &source, true, |_, _| outcome),
                (display_safe_lines(&source), None),
                "{label}"
            );
        }
        let nest = |n: usize| format!("fn f(){{{}{}}}", "{".repeat(n), "}".repeat(n));
        let over_budget = format!("//{}\n", "a".repeat(2 * 1024 * 1024));
        for (language, source) in [
            (Language::Unsupported, source.clone()),
            (Language::Rust, over_budget),
            (Language::Rust, format!("fn f(){{{}}}", "{}".repeat(60_000))),
            (Language::Rust, nest(4096)),
            (Language::Rust, String::new()),
            (Language::Rust, "\n\n".to_owned()),
        ] {
            let (text, note) = render(language, &source, true, highlight_checked);
            assert_eq!(note, None, "{} bytes", source.len());
            assert_eq!(text, highlight_to_ansi(language, &source));
            assert_eq!(text, display_safe_lines(&source));
        }
    }
}
