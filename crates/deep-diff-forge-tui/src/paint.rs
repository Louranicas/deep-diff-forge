// DDF review route: DDF-R32. Status and remaining work are recorded in the linked ledger; this comment does not claim delivery.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#remaining-module-routes
// Module index: docs/RECOMMENDATION_INTEGRATION.md#remaining-module-routes
//! Terminal-safe syntax painting: source text → coloured ratatui [`Span`]s.
//!
//! This is the one place where the [`deep_diff_forge_syntax`] highlight spans
//! meet the renderer. The security invariant is strict: a coloured span is only
//! ever built from text that [`display_safe`] left **byte-for-byte unchanged**.
//! If a line contains any terminal-unsafe control character or a Trojan-Source
//! bidi/invisible codepoint, the entire line is emitted as one escaped,
//! unstyled span — colouring never gets the chance to reintroduce a raw escape.
//! Both doors also expand tabs ([`expand_tabs`]): `display_safe` keeps a tab, and ratatui
//! drops it as a control character, which hid tab indentation in the inline view.

use crate::theme::Palette;
use deep_diff_forge_core::display_safe;
use deep_diff_forge_projection::expand_tabs;
use deep_diff_forge_syntax::{Language, highlight};
use ratatui::style::Style;
use ratatui::text::Span;
use std::borrow::Cow;

/// A single, fully-escaped span for arbitrary untrusted text (paths, labels).
#[must_use]
pub fn safe_span(raw: &str, style: Style) -> Span<'static> {
    Span::styled(expand_tabs(&display_safe(raw)).into_owned(), style)
}

/// Spans for one diff row's text that the caller already passed through [`display_safe`] (and
/// cut, wrapped or tab-expanded): `escaped` says whether `display_safe` changed the patch line.
/// Such a line is one unstyled span, as [`themed_spans`] gives an unsafe raw line, so the
/// invariant above holds for rows built from escaped text too (lane TUI, TUI-09: before 0.11.2
/// the diff rows were escaped first and then coloured, so a line with a raw `ESC` was
/// syntax-highlighted).
#[must_use]
pub fn row_spans(
    language: Language,
    shown: &str,
    escaped: bool,
    palette: &Palette,
    base: Style,
) -> Vec<Span<'static>> {
    if escaped {
        vec![Span::styled(expand_tabs(shown).into_owned(), base)]
    } else {
        themed_spans(language, shown, palette, base)
    }
}

/// Whether [`display_safe`] changes `raw`: it holds a terminal-unsafe or a Trojan-Source
/// character.
#[must_use]
pub fn needs_escaping(raw: &str) -> bool {
    matches!(display_safe(raw), Cow::Owned(_))
}

/// Convert one source line into themed, terminal-safe spans over `base`.
///
/// `base` carries the row's background tint (e.g. the added/removed gutter
/// colour); each highlighted token overrides only the foreground, so the tint
/// survives across the whole line.
#[must_use]
pub fn themed_spans(
    language: Language,
    raw: &str,
    palette: &Palette,
    base: Style,
) -> Vec<Span<'static>> {
    let raw = expand_tabs(raw);
    match display_safe(&raw) {
        // Unsafe content: never colour it — show the escaped form, unstyled.
        Cow::Owned(escaped) => vec![Span::styled(escaped, base)],
        // Clean content: safe to colour from the raw (== safe) text.
        Cow::Borrowed(safe) => color_clean(language, safe, palette, base),
    }
}

fn color_clean(
    language: Language,
    text: &str,
    palette: &Palette,
    base: Style,
) -> Vec<Span<'static>> {
    let spans = highlight(language, text);
    if spans.is_empty() {
        return vec![Span::styled(text.to_string(), base)];
    }
    let mut out = Vec::with_capacity(spans.len() * 2 + 1);
    let mut cursor = 0usize;
    for hs in spans {
        // Defensive against unsorted/overlapping/out-of-range spans: skip rather
        // than panic. `str::get` returns None on a non-char boundary.
        if hs.start < cursor || hs.start > hs.end || hs.end > text.len() {
            continue;
        }
        if hs.start > cursor
            && let Some(gap) = text.get(cursor..hs.start)
        {
            out.push(Span::styled(gap.to_string(), base));
        }
        if let Some(tok) = text.get(hs.start..hs.end) {
            let color = palette.class_color(hs.class);
            out.push(Span::styled(tok.to_string(), base.fg(color)));
            cursor = hs.end;
        }
    }
    if cursor < text.len()
        && let Some(rest) = text.get(cursor..)
    {
        out.push(Span::styled(rest.to_string(), base));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;

    fn palette() -> Palette {
        ThemeKind::Dark.palette()
    }

    fn joined(spans: &[Span<'static>]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn clean_text_round_trips_content() {
        let p = palette();
        let spans = themed_spans(Language::Rust, "let x = 1;", &p, Style::default());
        assert_eq!(joined(&spans), "let x = 1;");
    }

    #[test]
    fn keyword_gets_its_own_coloured_span() {
        let p = palette();
        let spans = themed_spans(Language::Rust, "fn main() {}", &p, Style::default());
        // "fn" is a keyword; there must be a span whose fg is the keyword colour.
        let kw = p.class_color(deep_diff_forge_syntax::HighlightClass::Keyword);
        assert!(spans.iter().any(|s| s.style.fg == Some(kw)));
    }

    #[test]
    fn raw_escape_never_survives() {
        let p = palette();
        let evil = "let x = \u{1b}[2J;";
        let spans = themed_spans(Language::Rust, evil, &p, Style::default());
        let out = joined(&spans);
        assert!(!out.contains('\u{1b}'), "raw ESC leaked through painting");
        assert!(out.contains("\\x1b"), "escaped form should be shown");
    }

    #[test]
    fn unsafe_line_is_a_single_unstyled_span() {
        let p = palette();
        let spans = themed_spans(Language::Rust, "a\u{1b}b", &p, Style::default());
        assert_eq!(spans.len(), 1);
    }

    #[test]
    fn unsupported_language_is_plain_single_span() {
        let p = palette();
        let spans = themed_spans(Language::Unsupported, "let x = 1;", &p, Style::default());
        assert_eq!(spans.len(), 1);
        assert_eq!(joined(&spans), "let x = 1;");
    }

    #[test]
    fn base_background_is_preserved_on_tokens() {
        let p = palette();
        let base = Style::default().bg(p.added_bg);
        let spans = themed_spans(Language::Rust, "fn f() {}", &p, base);
        assert!(spans.iter().all(|s| s.style.bg == Some(p.added_bg)));
    }

    #[test]
    fn empty_line_yields_one_span() {
        let p = palette();
        let spans = themed_spans(Language::Rust, "", &p, Style::default());
        assert_eq!(joined(&spans), "");
    }

    /// Lane TUI, TUI-09: a row whose patch line needed escaping is one unstyled span even
    /// when it arrives already escaped; a clean row is still coloured.
    #[test]
    fn an_escaped_row_is_never_coloured() {
        let p = palette();
        let raw = "let evil = \"\u{1b}[31mRED\";";
        assert!(needs_escaping(raw));
        let shown = display_safe(raw).into_owned();
        let spans = row_spans(
            Language::Rust,
            &shown,
            needs_escaping(raw),
            &p,
            Style::default(),
        );
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert_eq!(spans[0].style, Style::default());
        assert_eq!(joined(&spans), shown);
        let clean = "let calm = \"\\x1b[31mRED\";";
        assert!(!needs_escaping(clean));
        let spans = row_spans(Language::Rust, clean, false, &p, Style::default());
        assert!(spans.len() > 1, "a clean row is coloured: {spans:?}");
    }

    #[test]
    fn safe_span_escapes_paths() {
        let s = safe_span("a/\u{1b}b.rs", Style::default());
        assert!(!s.content.contains('\u{1b}'));
    }

    #[test]
    fn content_is_fully_reconstructable_with_unicode() {
        let p = palette();
        let src = "let s = \"café→\"; // 注释";
        let spans = themed_spans(Language::Rust, src, &p, Style::default());
        assert_eq!(joined(&spans), src);
    }

    /// Bug hunt 2026-11-01: ratatui drops a tab as a control character, so a raw tab reaching a
    /// span erased tab indentation from the inline view.
    #[test]
    fn spans_never_carry_a_raw_tab() {
        let p = palette();
        for raw in ["\t\treturn 1", "\tlet x = \u{1b};"] {
            let out = joined(&themed_spans(Language::Rust, raw, &p, Style::default()));
            assert!(!out.contains('\t'), "{out:?}");
            assert!(out.starts_with("    "), "{out:?}");
        }
        assert_eq!(
            joined(&themed_spans(
                Language::Rust,
                "\t\treturn 1",
                &p,
                Style::default()
            )),
            "        return 1"
        );
        assert_eq!(safe_span("a\tb.rs", Style::default()).content, "a    b.rs");
    }
}
