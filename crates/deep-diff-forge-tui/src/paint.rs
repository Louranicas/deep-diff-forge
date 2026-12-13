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

use crate::cells::{TOKEN_CLOSE, TOKEN_OPEN};
use crate::theme::Palette;
use deep_diff_forge_core::display_safe;
use deep_diff_forge_projection::expand_tabs;
use deep_diff_forge_syntax::{HighlightClass, Language, highlight};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use std::borrow::Cow;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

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
    if shown.contains([TOKEN_OPEN, TOKEN_CLOSE]) {
        token_spans(shown, palette, base)
    } else if escaped {
        vec![Span::styled(expand_tabs(shown).into_owned(), base)]
    } else {
        themed_spans(language, shown, palette, base)
    }
}

/// The style of a token (lane TUI-W row 6): the cockpit's own, reversed, which no source text
/// takes, so a source line that spells `\u{0301}` is not drawn as one.
#[must_use]
pub fn token_style(palette: &Palette) -> Style {
    Style::default()
        .fg(palette.accent)
        .add_modifier(Modifier::REVERSED)
}

/// The spans of a row that holds a token or part of one (a wrapped row can begin inside a token
/// or end inside one): the text between [`TOKEN_OPEN`] and [`TOKEN_CLOSE`] in the token style,
/// the rest unhighlighted in `base` (as an escaped row), the two marks taken out.
fn token_spans(shown: &str, palette: &Palette, base: Style) -> Vec<Span<'static>> {
    let shown = expand_tabs(shown);
    // A row that closes a token before it opens one begins inside it.
    let mut inside = match (shown.find(TOKEN_CLOSE), shown.find(TOKEN_OPEN)) {
        (Some(close), Some(open)) => close < open,
        (Some(_), None) => true,
        _ => false,
    };
    let mut out = Vec::new();
    let mut piece = String::new();
    let flush = |piece: &mut String, out: &mut Vec<Span<'static>>, inside: bool| {
        if !piece.is_empty() {
            let style = if inside { token_style(palette) } else { base };
            out.push(Span::styled(std::mem::take(piece), style));
        }
    };
    for c in shown.chars() {
        match c {
            TOKEN_OPEN => {
                flush(&mut piece, &mut out, inside);
                inside = true;
            }
            TOKEN_CLOSE => {
                flush(&mut piece, &mut out, inside);
                inside = false;
            }
            c => piece.push(c),
        }
    }
    flush(&mut piece, &mut out, inside);
    if out.is_empty() {
        out.push(Span::styled(String::new(), base));
    }
    out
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
    whole_graphemes(text, &spans)
        .into_iter()
        .map(|(range, class)| {
            let style = class.map_or(base, |class| base.fg(palette.class_color(class)));
            Span::styled(text[range].to_string(), style)
        })
        .collect()
}

/// The spans of `text` as `(bytes, class)`, gaps between tokens unclassed, every grapheme whole in
/// one span (lane TUI-W row 2; Vesper's answer 6). The renderer cuts each span into graphemes on
/// its own, so a highlight boundary inside a cluster left its marks first in the next span, where
/// they were drawn in no cell (`let x = 1` U+0301 `;` showed `1`), and the cockpit's one width,
/// counted on the whole row, would not have been the renderer's. A boundary inside a grapheme
/// moves to the grapheme's end: the span holding the grapheme's first scalar (its base) holds the
/// whole grapheme and gives its style to the marks after the base; a leading grapheme with no base
/// keeps its own span. Every byte of `text` is in exactly one range, in order, none empty; spans
/// that are unsorted, overlapping or out of range are left to the gaps, as before.
fn whole_graphemes(
    text: &str,
    spans: &[deep_diff_forge_syntax::HighlightSpan],
) -> Vec<(Range<usize>, Option<HighlightClass>)> {
    let bounds: Vec<usize> = text
        .grapheme_indices(true)
        .map(|(at, _)| at)
        .chain([text.len()])
        .collect();
    // The first grapheme boundary at or after `at` (`at` is at most the text's length).
    let snap = |at: usize| bounds[bounds.partition_point(|&b| b < at)];
    let mut out = Vec::with_capacity(spans.len() * 2 + 1);
    let mut cursor = 0;
    for hs in spans {
        if hs.start > hs.end || hs.end > text.len() {
            continue;
        }
        let (start, end) = (snap(hs.start), snap(hs.end));
        if start < cursor || start >= end {
            continue;
        }
        if start > cursor {
            out.push((cursor..start, None));
        }
        out.push((start..end, Some(hs.class)));
        cursor = end;
    }
    if cursor < text.len() {
        out.push((cursor..text.len(), None));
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

    use deep_diff_forge_syntax::{HighlightClass as C, HighlightSpan};

    fn span(start: usize, end: usize, class: C) -> HighlightSpan {
        HighlightSpan { start, end, class }
    }

    /// The properties of [`whole_graphemes`] on `text` and `spans`: every byte exactly once, in
    /// order, no empty range, every boundary a grapheme boundary, and every grapheme in the range
    /// of the span (or gap) that held its first scalar.
    fn check_whole(text: &str, spans: &[HighlightSpan]) -> Vec<(Range<usize>, Option<C>)> {
        let out = whole_graphemes(text, spans);
        let mut at = 0;
        for (range, _) in &out {
            assert_eq!(range.start, at, "{text:?} {out:?}");
            assert!(range.end > range.start, "{text:?} {out:?}");
            at = range.end;
        }
        assert_eq!(at, text.len(), "{text:?} {out:?}");
        let bounds: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
        for (range, class) in &out {
            assert!(bounds.contains(&range.start), "{text:?} {out:?}");
            // The first scalar of each grapheme in the range had this class (or none) before.
            for (g, _) in text[range.clone()].grapheme_indices(true) {
                let first = range.start + g;
                let before = spans
                    .iter()
                    .filter(|s| s.start <= s.end && s.end <= text.len())
                    .find(|s| s.start <= first && first < s.end)
                    .map(|s| s.class);
                if let Some(before) = before {
                    // A token that kept its base keeps its class; a token wholly inside an
                    // earlier grapheme was given to that grapheme's span.
                    assert!(
                        *class == Some(before)
                            || spans.iter().any(|s| s.class == before && s.start > first),
                        "{text:?} {out:?} at {first}"
                    );
                }
            }
        }
        out
    }

    /// Lane TUI-W row 2 (Vesper's answer 6): several style boundaries inside one grapheme, a
    /// leading mark with no base, an emoji ZWJ cluster, the highlighted-token case.
    #[test]
    fn every_span_holds_whole_graphemes() {
        // e with three marks, a boundary before each mark: one grapheme, the base's class.
        let text = "e\u{301}\u{300}\u{302}x";
        let out = check_whole(
            text,
            &[
                span(0, 1, C::Keyword),
                span(1, 3, C::Type),
                span(3, 5, C::Number),
                span(5, 7, C::Comment),
            ],
        );
        assert_eq!(out, [(0..7, Some(C::Keyword)), (7..8, None)]);
        // A leading mark keeps its own span; the letter after it is its own grapheme.
        let out = check_whole("\u{301}x", &[span(0, 2, C::Type), span(2, 3, C::Number)]);
        assert_eq!(out, [(0..2, Some(C::Type)), (2..3, Some(C::Number))]);
        // An emoji ZWJ sequence split by a token boundary at the joiner: one span.
        let zwj = "\u{1F468}\u{200D}\u{1F469}!";
        let out = check_whole(zwj, &[span(0, 4, C::Type), span(4, 11, C::Number)]);
        assert_eq!(out, [(0..11, Some(C::Type)), (11..12, None)]);
        // The highlighted-token case: a mark after a number token goes with the number.
        let out = check_whole(
            "1\u{301};",
            &[span(0, 1, C::Number), span(3, 4, C::Operator)],
        );
        assert_eq!(out, [(0..3, Some(C::Number)), (3..4, Some(C::Operator))]);
        // Malformed spans stay with the gaps.
        let out = check_whole("abc", &[span(2, 1, C::Number), span(1, 9, C::Type)]);
        assert_eq!(out, [(0..3, None)]);
    }

    /// The same properties over random texts and random token sets (a fixed seed).
    #[test]
    fn whole_graphemes_keep_every_byte_once_on_random_input() {
        let units = [
            "a",
            "1",
            " ",
            "\u{301}",
            "\u{300}",
            "\u{200D}",
            "\u{1F468}",
            "\u{FE0F}",
            "界",
            "\u{FF76}",
            "\u{FF9E}",
            "\u{1100}",
            "\u{1161}",
            "\u{11A8}",
            "\u{600}",
            ";",
            "    ",
        ];
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % (n as u64)).unwrap()
        };
        for _ in 0..3000 {
            let text: String = (0..next(12)).map(|_| units[next(units.len())]).collect();
            let mut cuts: Vec<usize> = (0..next(6))
                .map(|_| next(text.len() + 1))
                .filter(|&c| text.is_char_boundary(c))
                .collect();
            cuts.sort_unstable();
            cuts.dedup();
            let classes = [C::Keyword, C::Type, C::Number, C::Comment];
            let spans: Vec<HighlightSpan> = cuts
                .windows(2)
                .map(|w| span(w[0], w[1], classes[next(4)]))
                .collect();
            check_whole(&text, &spans);
        }
    }

    /// The highlighted-token case through the product's spans: a tab beside a cluster, the mark
    /// after a number drawn with the number, nothing lost.
    #[test]
    fn a_mark_after_a_token_is_in_its_bases_span() {
        let p = palette();
        let raw = "\tlet x = 1\u{301};\te\u{301}";
        let spans = themed_spans(Language::Rust, raw, &p, Style::default());
        assert_eq!(joined(&spans), "    let x = 1\u{301};    e\u{301}");
        assert!(
            spans.iter().any(|s| s.content.contains("1\u{301}")),
            "{spans:?}"
        );
        assert!(
            spans.iter().all(|s| !s.content.starts_with('\u{301}')),
            "{spans:?}"
        );
    }
}
