//! What `highlight` prints (KI-425, KI-436): the text for stdout and, when colour was requested
//! or selected and highlighting was unavailable for a cause that has a note, that cause's one note
//! for stderr.

use deep_diff_forge_syntax::{HighlightOutcome, Language, display_safe_lines, to_ansi};
use std::io::Write;

/// The one stderr line `highlight` writes when colour was requested or selected and the parse
/// was cut by its time budget (the security reader's wording,
/// `tests2-review/vesper-answer-1-findings.md` section 3). It carries no source text and no path.
pub(crate) const TIME_BUDGET_NOTE: &str = "note: syntax highlighting was unavailable (parse time budget exceeded); showing terminal-safe uncoloured text";

// The notes for the other causes (KI-436), in the reader's words
// (`hl2-review/astra-answer-0-note-texts.md` section 1). None carries a number, a path or source
// text.

/// The note for [`HighlightOutcome::ByteBudgetExceeded`].
pub(crate) const BYTE_LIMIT_NOTE: &str = "note: syntax highlighting was unavailable (source byte limit exceeded); showing terminal-safe uncoloured text";
/// The note for [`HighlightOutcome::NodeBudgetExceeded`].
pub(crate) const NODE_LIMIT_NOTE: &str = "note: syntax highlighting was unavailable (syntax tree node limit exceeded); showing terminal-safe uncoloured text";
/// The note for [`HighlightOutcome::DepthLimitExceeded`].
pub(crate) const DEPTH_LIMIT_NOTE: &str = "note: syntax highlighting was unavailable (syntax tree depth limit exceeded); showing terminal-safe uncoloured text";
/// The note for [`HighlightOutcome::QueryUnavailable`].
pub(crate) const QUERY_NOTE: &str = "note: syntax highlighting was unavailable (highlight query could not be compiled); showing terminal-safe uncoloured text";
/// The note for [`HighlightOutcome::GrammarUnavailable`].
pub(crate) const GRAMMAR_NOTE: &str = "note: syntax highlighting was unavailable (language grammar could not be loaded); showing terminal-safe uncoloured text";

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
    let note = match check(language, source) {
        HighlightOutcome::Highlighted(spans) if !spans.is_empty() => {
            return (to_ansi(source, &spans), None);
        }
        // An unrecognised extension and a successful query with no spans: the plain text and no
        // note (KI-436).
        HighlightOutcome::Highlighted(_) | HighlightOutcome::UnsupportedLanguage => None,
        HighlightOutcome::TimeBudgetExceeded => Some(TIME_BUDGET_NOTE),
        HighlightOutcome::ByteBudgetExceeded => Some(BYTE_LIMIT_NOTE),
        HighlightOutcome::NodeBudgetExceeded => Some(NODE_LIMIT_NOTE),
        HighlightOutcome::DepthLimitExceeded => Some(DEPTH_LIMIT_NOTE),
        HighlightOutcome::QueryUnavailable => Some(QUERY_NOTE),
        HighlightOutcome::GrammarUnavailable => Some(GRAMMAR_NOTE),
    };
    (display_safe_lines(source), note)
}

/// Write `text` to `out` and flush it, then `note`, if there is one, as one line to `err`. A
/// failure to write or flush `text` is returned before anything is written to `err`; a failure to
/// write the note is dropped, as the crate's `eprintln!` drops it.
pub(crate) fn write(
    text: &str,
    note: Option<&str>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> std::io::Result<()> {
    out.write_all(text.as_bytes())?;
    out.flush()?;
    if let Some(note) = note {
        let _ = writeln!(err, "{note}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        BYTE_LIMIT_NOTE, DEPTH_LIMIT_NOTE, GRAMMAR_NOTE, NODE_LIMIT_NOTE, QUERY_NOTE,
        TIME_BUDGET_NOTE, color_selected, render, write,
    };
    use deep_diff_forge_syntax::{
        HighlightOutcome, Language, display_safe_lines, highlight_checked, highlight_to_ansi,
    };
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// Rust long enough to reach several of the parse's progress checks, with an `ESC` in a
    /// comment that must come out escaped.
    fn source() -> String {
        "fn a() -> u32 { 1 }\n// \u{1b}[2J\n".repeat(20)
    }

    fn opts(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    /// KI-425, forced colour and a parse cut by its time budget: the text is the complete
    /// terminal-safe plain source (the same bytes `--no-color` prints) and stderr gets exactly
    /// the one note. `highlight` then returns and the process exits 0 (no other exit on this path).
    #[test]
    fn forced_colour_parse_timeout_prints_the_plain_source_and_one_note() {
        let source = source();
        let color = color_selected(&opts(&["--color"]), false);
        let (text, note) = render(Language::Rust, &source, color, |_, _| {
            HighlightOutcome::TimeBudgetExceeded
        });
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
        let color = color_selected(&[], true);
        let (text, note) = render(Language::Rust, &source, color, |_, _| {
            HighlightOutcome::TimeBudgetExceeded
        });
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

    /// Every outcome that has a note, with its note.
    fn noted() -> [(HighlightOutcome, &'static str); 6] {
        [
            (HighlightOutcome::TimeBudgetExceeded, TIME_BUDGET_NOTE),
            (HighlightOutcome::ByteBudgetExceeded, BYTE_LIMIT_NOTE),
            (HighlightOutcome::NodeBudgetExceeded, NODE_LIMIT_NOTE),
            (HighlightOutcome::DepthLimitExceeded, DEPTH_LIMIT_NOTE),
            (HighlightOutcome::QueryUnavailable, QUERY_NOTE),
            (HighlightOutcome::GrammarUnavailable, GRAMMAR_NOTE),
        ]
    }

    /// `--no-color`: no note, and the checker it is given is never called; the text is the same
    /// safe plain text the cut parse prints. KI-436: the same for every cause that has a note,
    /// with `--no-color` alone, with both flags in either order, and with neither flag when stdout
    /// is not a terminal.
    #[test]
    fn no_color_neither_parses_nor_notes() {
        let source = source();
        for (outcome, _) in noted() {
            for (words, terminal) in [
                (&["--no-color"][..], true),
                (&["--no-color", "--color"][..], true),
                (&["--color", "--no-color"][..], true),
                (&[][..], false),
            ] {
                let label = format!("{outcome:?} {words:?} terminal={terminal}");
                let called = Cell::new(false);
                let color = color_selected(&opts(words), terminal);
                let (text, note) = render(Language::Rust, &source, color, |_, _| {
                    called.set(true);
                    outcome.clone()
                });
                assert_eq!(note, None, "--no-color: no note: {label}");
                assert!(!called.get(), "--no-color: no parse: {label}");
                assert_eq!(text, display_safe_lines(&source), "{label}");
            }
        }
    }

    /// KI-436: with colour on, each cause other than the timeout prints the plain text, the same
    /// bytes `--no-color` prints, and only its own note, in the reader's words. The real checker
    /// reaches the byte limit; the node, depth, query and grammar outcomes are injected here and
    /// produced in the syntax crate's own tests.
    #[test]
    fn each_other_cause_with_colour_prints_the_plain_text_and_its_own_note() {
        let source = source();
        for (outcome, expected) in [
            (
                HighlightOutcome::ByteBudgetExceeded,
                "note: syntax highlighting was unavailable (source byte limit exceeded); showing terminal-safe uncoloured text",
            ),
            (
                HighlightOutcome::NodeBudgetExceeded,
                "note: syntax highlighting was unavailable (syntax tree node limit exceeded); showing terminal-safe uncoloured text",
            ),
            (
                HighlightOutcome::DepthLimitExceeded,
                "note: syntax highlighting was unavailable (syntax tree depth limit exceeded); showing terminal-safe uncoloured text",
            ),
            (
                HighlightOutcome::QueryUnavailable,
                "note: syntax highlighting was unavailable (highlight query could not be compiled); showing terminal-safe uncoloured text",
            ),
            (
                HighlightOutcome::GrammarUnavailable,
                "note: syntax highlighting was unavailable (language grammar could not be loaded); showing terminal-safe uncoloured text",
            ),
        ] {
            let label = format!("{outcome:?}");
            for color in [
                color_selected(&opts(&["--color"]), false),
                color_selected(&[], true),
            ] {
                let (text, note) = render(Language::Rust, &source, color, |_, _| outcome.clone());
                assert_eq!(note, Some(expected), "{label}: its own note");
                assert_eq!(
                    text,
                    render(Language::Rust, &source, false, |_, _| unreachable!()).0,
                    "{label}: the --no-color text"
                );
                assert!(!text.contains('\u{1b}'), "{label}: {text:?}");
            }
            assert!(!expected.contains('\n'), "{label}");
        }
        let notes = noted().map(|(_, note)| note);
        for (i, note) in notes.iter().enumerate() {
            assert_eq!(notes.iter().filter(|n| *n == note).count(), 1, "{i}");
        }

        let over_budget = format!("//{}\n", "a".repeat(2 * 1024 * 1024));
        assert_eq!(
            render(Language::Rust, &over_budget, true, highlight_checked),
            (display_safe_lines(&over_budget), Some(BYTE_LIMIT_NOTE)),
            "the real checker over the byte limit"
        );
    }

    /// KI-436: an unrecognised extension, a successful query with no spans (an empty file, a
    /// file of blank lines) print with colour on what they print without it and note nothing.
    #[test]
    fn an_unrecognised_extension_and_a_spanless_success_note_nothing() {
        let source = source();
        for outcome in [
            HighlightOutcome::Highlighted(Vec::new()),
            HighlightOutcome::UnsupportedLanguage,
        ] {
            let label = format!("{outcome:?}");
            assert_eq!(
                render(Language::Rust, &source, true, |_, _| outcome),
                (display_safe_lines(&source), None),
                "{label}: no note"
            );
        }
        for (language, source) in [
            (Language::Unsupported, source.clone()),
            (Language::Rust, String::new()),
            (Language::Rust, "\n\n".to_owned()),
        ] {
            let (text, note) = render(language, &source, true, highlight_checked);
            assert_eq!(note, None, "{language:?} {} bytes: no note", source.len());
            assert_eq!(text, highlight_to_ansi(language, &source));
            assert_eq!(text, display_safe_lines(&source));
        }
    }

    /// One buffer behind two writers, as `2>&1` gives one file behind stdout and stderr.
    #[derive(Clone, Default)]
    struct Shared(Rc<RefCell<Vec<u8>>>);

    impl std::io::Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A writer that refuses every write.
    struct Refusing;

    impl std::io::Write for Refusing {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("refused"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Both writes go through one shared buffer: the text, then the note, exactly once; no note
    /// when there is none; and nothing on the note's writer when the text cannot be written.
    #[test]
    fn the_text_then_the_note_once_on_one_shared_stream() {
        let text = display_safe_lines(&source());
        let shared = Shared::default();
        write(
            &text,
            Some(TIME_BUDGET_NOTE),
            &mut shared.clone(),
            &mut shared.clone(),
        )
        .unwrap();
        let bytes = String::from_utf8(shared.0.borrow().clone()).unwrap();
        assert_eq!(
            bytes,
            format!("{text}{TIME_BUDGET_NOTE}\n"),
            "the text, then the note, exactly once"
        );
        assert_eq!(bytes.matches(TIME_BUDGET_NOTE).count(), 1);

        let shared = Shared::default();
        write(&text, None, &mut shared.clone(), &mut shared.clone()).unwrap();
        assert_eq!(
            *shared.0.borrow(),
            text.as_bytes(),
            "no note: the text only"
        );

        let err = Shared::default();
        assert!(
            write(
                &text,
                Some(TIME_BUDGET_NOTE),
                &mut Refusing,
                &mut err.clone()
            )
            .is_err()
        );
        assert_eq!(err.0.borrow().len(), 0, "a failed text write: no note");
    }
}
