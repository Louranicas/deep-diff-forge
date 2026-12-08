//! The second reading of a Python or JavaScript line (KI-394, lane UNI-4, ruling 0 with Vesper's
//! seven conditions): a call that the language reads under another spelling of its name.
//!
//! Python reads an identifier by its NFKC form, so `ｅval(y)` and `ſubprocess.run(x)` call `eval`
//! and use `subprocess` (Python 3.15.2's `ast` reads those names; it refuses the same spelling of
//! a keyword: `ｄef`, `ｒaise`, `ａssert`, `Ｔrue`). JavaScript reads the escape `\u0065` or
//! `\u{65}` in a name as the letter `e`, so `\u0065val(y)` calls `eval` (node v24.22.1 reaches
//! it; an escaped keyword, `\u006eew` or `c\u0061tch`, is a syntax error there). No release reported
//! these spellings.
//!
//! This module makes the text of that reading from the code view of one line, and nothing else:
//! [`python`] replaces each character past ASCII whose NFKC form is ASCII name text (the table
//! [`NFKC_ASCII`]) by that text; [`javascript`] replaces each escape that spells an ASCII letter,
//! digit, `_` or `$` by that byte. Each is one forward pass over the line: every byte of the line
//! is read once, what it writes is never read again by it, and no escape is decoded twice. Each
//! byte written is marked when the pass made it ([`Spelled::changed`]), so a rule can ask that
//! the literal parts of its token (a keyword, `True`, `new`, punctuation) stand in the line as
//! written and only its name parts be read in another spelling (`evidence`'s marked tokens).
//! The reading only adds: a rule's plain reading is kept, and an item either finds is one item.
//! No newline is written, so a line's place in its hunk and its number never change.
//!
//! Bounds: a folded Python line is at most twice the line's length (no character's text is longer
//! than twice its UTF-8 length; `scripts/nfkc_ascii_table.py` checks it, and the longest is four
//! letters for three bytes); a decoded JavaScript line is never longer than the line. The marks
//! are one byte for each byte written, and the raw line of an import ([`Spelled::raw`]) one more
//! copy of the line at most. So a line read this way holds at most four bytes for each of its
//! own beside it (a test holds it with the reading's own count, `bytes_peak`), and the cost is
//! linear in its length.

/// The text of the second reading of one line.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Spelled {
    /// The code view with the other spellings read as ASCII.
    pub(crate) text: String,
    /// For each byte of `text`, whether the pass wrote it in place of another spelling.
    pub(crate) changed: Vec<bool>,
    /// The raw line with the same replacements at the same places, so that the byte where a
    /// module name begins in `text` is where it begins in this line too (an import's specifier
    /// is read from the raw line); `None` for Python, and when the raw line does not hold the
    /// replaced bytes where the code view does.
    pub(crate) raw: Option<String>,
    /// Counts the bytes this reading holds while it is alive (`bytes_peak`).
    _held: Held,
}

std::thread_local! {
    /// The bytes the second readings alive on this thread hold now, and the most since the
    /// count was last begun (`bytes_peak`).
    static HELD_BYTES: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// The bytes one second reading holds (its text, its marks, its raw line, as allocated), counted
/// while it is alive.
#[derive(Debug, PartialEq, Eq)]
struct Held(usize);

impl Held {
    fn of(bytes: usize) -> Self {
        HELD_BYTES.with(|count| {
            let (alive, peak) = count.get();
            let alive = alive.saturating_add(bytes);
            count.set((alive, peak.max(alive)));
        });
        Self(bytes)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        HELD_BYTES.with(|count| {
            let (alive, peak) = count.get();
            count.set((alive.saturating_sub(self.0), peak));
        });
    }
}

/// The most bytes that second readings alive at one time have held on this thread since the
/// last call, which begins the count again: the allocations of [`python`] and [`javascript`]
/// (the capacity of each buffer they keep, and of the list of replacements a JavaScript line
/// makes on the way). For tests that hold the bound of the module's documentation.
#[cfg(test)]
pub(crate) fn bytes_peak() -> usize {
    HELD_BYTES.with(|count| {
        let (alive, peak) = count.get();
        count.set((alive, alive));
        peak
    })
}

impl Spelled {
    fn new(text: String, changed: Vec<bool>, raw: Option<String>) -> Self {
        let bytes = text.capacity() + changed.capacity() + raw.as_ref().map_or(0, String::capacity);
        Self {
            text,
            changed,
            raw,
            _held: Held::of(bytes),
        }
    }
}

/// The second reading of a Python code view, or `None` when no character of it is in
/// [`NFKC_ASCII`] (every line of ASCII is none).
pub(crate) fn python(code: &str) -> Option<Spelled> {
    if code.is_ascii() {
        return None;
    }
    // The bound: no character's text is longer than twice its UTF-8 length.
    let room = code.len().checked_mul(2)?;
    let mut text = String::with_capacity(room);
    let mut changed: Vec<bool> = Vec::with_capacity(room);
    let mut any = false;
    for c in code.chars() {
        if let Some(ascii) = fold(c) {
            text.push_str(ascii);
            changed.extend(std::iter::repeat_n(true, ascii.len()));
            any = true;
        } else {
            text.push(c);
            changed.extend(std::iter::repeat_n(false, c.len_utf8()));
        }
    }
    if !any || spells_a_keyword(&text, &changed, PYTHON_KEYWORDS) {
        return None;
    }
    Some(Spelled::new(text, changed, None))
}

/// The keywords of Python 3.15.2 (`keyword.kwlist`; the soft keywords are names).
pub(crate) const PYTHON_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// The reserved words of ECMA-262 (with `true`, `false`, `null`, and those of strict code), and
/// `from`, a keyword in an import that node v24.22.1 refuses escaped.
pub(crate) const JS_KEYWORDS: &[&str] = &[
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "let",
    "static",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "from",
];

/// Whether a run of ASCII name characters of `text` that the pass wrote in part (`changed`) is
/// one of `keywords`. Such a line gets no second reading: a keyword cannot be spelled so where
/// the language reads a keyword (Python 3.15.2 refuses `ｄef` and `ａsync def`, node v24.22.1
/// refuses an escaped `new`), and where the language reads it as a name (`x = ａnd` is the name
/// `and` to Python, `x.\u0069f` a property to node) the line is left to the plain reading, which
/// reads it as written. One pass over the text.
fn spells_a_keyword(text: &str, changed: &[bool], keywords: &[&str]) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !(bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
            at += 1;
        }
        let spelled = changed
            .get(start..at)
            .is_some_and(|run| run.contains(&true));
        if spelled
            && text
                .get(start..at)
                .is_some_and(|run| keywords.contains(&run))
        {
            return true;
        }
    }
    false
}

/// The ASCII name text that Python reads `c` as, when `c` is past ASCII and in [`NFKC_ASCII`].
pub(crate) fn fold(c: char) -> Option<&'static str> {
    if c.is_ascii() {
        return None;
    }
    let c = u32::from(c);
    NFKC_ASCII
        .binary_search_by(|&(point, _)| point.cmp(&c))
        .ok()
        .map(|at| NFKC_ASCII[at].1)
}

/// The second reading of a JavaScript or TypeScript code view (`code`), with `raw`, the line it
/// was made from; `None` when no escape of the view spells an ASCII name character.
///
/// One forward pass: at a backslash, a second backslash is copied with it (`\\u0065` is no
/// escape); `\u` and four hex digits, or `\u{`, hex digits and `}` naming at most U+10FFFF, is an
/// escape, replaced by its byte when it spells an ASCII letter, digit, `_` or `$`, and copied as
/// written otherwise (a character past ASCII, a quote, a backslash); anything else that starts
/// `\u` (`\u{}`, `\u00`, `\u{110000}`, an unclosed `\u{`) is copied as written, as far as it was
/// read. What is written is never read again.
pub(crate) fn javascript(code: &str, raw: &str) -> Option<Spelled> {
    let bytes = code.as_bytes();
    if !bytes.windows(2).any(|pair| pair == b"\\u") {
        return None;
    }
    let mut text: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut changed: Vec<bool> = Vec::with_capacity(bytes.len());
    // The raw line with the same replacements, made in the same pass: the code the view keeps
    // is where it was in the line, so each escape is at the same bytes there (`None` when not).
    // (Only ASCII bytes replace whole escapes of ASCII, so the text is UTF-8 where the view was.)
    let mut raw_out: Option<Vec<u8>> = Some(Vec::with_capacity(raw.len()));
    let mut any = false;
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        let (len, byte) = match rest {
            [b'\\', b'\\', ..] => (2, None),
            [b'\\', b'u', ..] => match escape(rest) {
                Escape::Name(byte, len) => (len, Some(byte)),
                Escape::Other(len) => (len, None),
            },
            _ => (1, None),
        };
        let written = raw.as_bytes().get(at..at + len);
        if let Some(byte) = byte {
            text.push(byte);
            changed.push(true);
            any = true;
            raw_out = raw_out
                .filter(|_| written == Some(&rest[..len]))
                .map(|mut out| {
                    out.push(byte);
                    out
                });
        } else {
            text.extend_from_slice(&rest[..len]);
            changed.extend(std::iter::repeat_n(false, len));
            raw_out = raw_out.and_then(|mut out| {
                out.extend_from_slice(written?);
                Some(out)
            });
        }
        at += len;
    }
    if !any {
        return None;
    }
    let text = String::from_utf8(text).ok()?;
    if spells_a_keyword(&text, &changed, JS_KEYWORDS) {
        return None;
    }
    // What the view does not keep of the line (a comment cut at its start) follows as written.
    let raw = raw_out
        .and_then(|mut out| {
            out.extend_from_slice(raw.as_bytes().get(bytes.len()..)?);
            Some(out)
        })
        .and_then(|out| String::from_utf8(out).ok());
    Some(Spelled::new(text, changed, raw))
}

/// What starts at a backslash and a `u`.
enum Escape {
    /// An escape that spells this ASCII name byte, this many bytes long.
    Name(u8, usize),
    /// Anything else, copied as written: this many bytes of it were read.
    Other(usize),
}

/// The escape at the start of `rest` (which starts `\u`).
fn escape(rest: &[u8]) -> Escape {
    let hex = |b: &u8| b.is_ascii_hexdigit();
    let (value, len) = if rest.get(2) == Some(&b'{') {
        let digits = rest[3..].iter().take_while(|b| hex(b)).count();
        let read = 3 + digits;
        if digits == 0 || rest.get(read) != Some(&b'}') {
            return Escape::Other(read);
        }
        // Leading zeros are allowed; a value past U+10FFFF is no escape. Checked arithmetic: a
        // long run of digits saturates instead of wrapping.
        let value = rest[3..read].iter().try_fold(0u32, |value, b| {
            let digit = char::from(*b).to_digit(16)?;
            value.checked_mul(16)?.checked_add(digit)
        });
        match value {
            Some(value) if value <= 0x0010_FFFF => (value, read + 1),
            _ => return Escape::Other(read + 1),
        }
    } else {
        let digits = rest[2..].iter().take(4).take_while(|b| hex(b)).count();
        if digits < 4 {
            return Escape::Other(2 + digits);
        }
        let value = rest[2..6].iter().fold(0u32, |value, b| {
            value * 16 + char::from(*b).to_digit(16).unwrap_or(0)
        });
        (value, 6)
    };
    match u8::try_from(value) {
        Ok(byte) if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' => {
            Escape::Name(byte, len)
        }
        _ => Escape::Other(len),
    }
}

/// Whether `marked` (a token with its name parts in braces, `raise {NotImplementedError}`) is the
/// token `token` with its braces taken out.
pub(crate) fn marks(marked: &str, token: &str) -> bool {
    marked
        .bytes()
        .filter(|b| !matches!(b, b'{' | b'}'))
        .eq(token.bytes())
}

/// Whether, for the token whose marked form is `marked` matched at byte `start` of `text`, every
/// byte outside its name parts stands as written: none of them is in `changed`. A trailing `*`
/// or `$` of the token is its form, not a byte of the text.
pub(crate) fn literals_kept(marked: &str, start: usize, changed: &[bool]) -> bool {
    let marked = marked.trim_end_matches(['*', '$']);
    let mut at = start;
    let mut in_name = false;
    for b in marked.bytes() {
        match b {
            b'{' => in_name = true,
            b'}' => in_name = false,
            _ => {
                if !in_name && changed.get(at).copied().unwrap_or(false) {
                    return false;
                }
                at += 1;
            }
        }
    }
    true
}

/// Whether `table` ascends with no point twice (the binary search needs it).
#[cfg(test)]
pub(crate) fn ascends(table: &[(u32, &str)]) -> bool {
    table.windows(2).all(|pair| pair[0].0 < pair[1].0)
}

/// The characters past ASCII that go on a name (`XID_Continue`) and whose NFKC form is ASCII
/// name text, with that text, by Unicode 18.0.0: printed by `scripts/nfkc_ascii_table.py` from
/// the pinned Unicode Character Database files (it checks their SHA-256) and checked against it
/// with `--check`. Not Python's own table: Python 3.15.2 has Unicode 17.0.0, which lacks U+209D,
/// U+209E and U+209F (subscript w, y, z), so it refuses a line that holds one where this reads a
/// name (a stated skew: a false item at most); the test
/// `the_fold_table_is_cpython_s_answer_but_for_unicode_18` holds the rest equal to Python's
/// own answer (`fixtures/unicode/nfkc-ascii-cpython.txt`).
pub(crate) const NFKC_ASCII: &[(u32, &str)] = &[
    // BEGIN NFKC_ASCII (scripts/nfkc_ascii_table.py)
    // Unicode 18.0.0 (pinned input, see the script); 944 characters.
    (0x000AA, "a"),
    (0x000BA, "o"),
    (0x00132, "IJ"),
    (0x00133, "ij"),
    (0x0017F, "s"),
    (0x001C7, "LJ"),
    (0x001C8, "Lj"),
    (0x001C9, "lj"),
    (0x001CA, "NJ"),
    (0x001CB, "Nj"),
    (0x001CC, "nj"),
    (0x001F1, "DZ"),
    (0x001F2, "Dz"),
    (0x001F3, "dz"),
    (0x002B0, "h"),
    (0x002B2, "j"),
    (0x002B3, "r"),
    (0x002B7, "w"),
    (0x002B8, "y"),
    (0x002E1, "l"),
    (0x002E2, "s"),
    (0x002E3, "x"),
    (0x01D2C, "A"),
    (0x01D2E, "B"),
    (0x01D30, "D"),
    (0x01D31, "E"),
    (0x01D33, "G"),
    (0x01D34, "H"),
    (0x01D35, "I"),
    (0x01D36, "J"),
    (0x01D37, "K"),
    (0x01D38, "L"),
    (0x01D39, "M"),
    (0x01D3A, "N"),
    (0x01D3C, "O"),
    (0x01D3E, "P"),
    (0x01D3F, "R"),
    (0x01D40, "T"),
    (0x01D41, "U"),
    (0x01D42, "W"),
    (0x01D43, "a"),
    (0x01D47, "b"),
    (0x01D48, "d"),
    (0x01D49, "e"),
    (0x01D4D, "g"),
    (0x01D4F, "k"),
    (0x01D50, "m"),
    (0x01D52, "o"),
    (0x01D56, "p"),
    (0x01D57, "t"),
    (0x01D58, "u"),
    (0x01D5B, "v"),
    (0x01D62, "i"),
    (0x01D63, "r"),
    (0x01D64, "u"),
    (0x01D65, "v"),
    (0x01D9C, "c"),
    (0x01DA0, "f"),
    (0x01DBB, "z"),
    (0x02071, "i"),
    (0x0207F, "n"),
    (0x02090, "a"),
    (0x02091, "e"),
    (0x02092, "o"),
    (0x02093, "x"),
    (0x02095, "h"),
    (0x02096, "k"),
    (0x02097, "l"),
    (0x02098, "m"),
    (0x02099, "n"),
    (0x0209A, "p"),
    (0x0209B, "s"),
    (0x0209C, "t"),
    (0x0209D, "w"),
    (0x0209E, "y"),
    (0x0209F, "z"),
    (0x02102, "C"),
    (0x0210A, "g"),
    (0x0210B, "H"),
    (0x0210C, "H"),
    (0x0210D, "H"),
    (0x0210E, "h"),
    (0x02110, "I"),
    (0x02111, "I"),
    (0x02112, "L"),
    (0x02113, "l"),
    (0x02115, "N"),
    (0x02119, "P"),
    (0x0211A, "Q"),
    (0x0211B, "R"),
    (0x0211C, "R"),
    (0x0211D, "R"),
    (0x02124, "Z"),
    (0x02128, "Z"),
    (0x0212A, "K"),
    (0x0212C, "B"),
    (0x0212D, "C"),
    (0x0212F, "e"),
    (0x02130, "E"),
    (0x02131, "F"),
    (0x02133, "M"),
    (0x02134, "o"),
    (0x02139, "i"),
    (0x02145, "D"),
    (0x02146, "d"),
    (0x02147, "e"),
    (0x02148, "i"),
    (0x02149, "j"),
    (0x02160, "I"),
    (0x02161, "II"),
    (0x02162, "III"),
    (0x02163, "IV"),
    (0x02164, "V"),
    (0x02165, "VI"),
    (0x02166, "VII"),
    (0x02167, "VIII"),
    (0x02168, "IX"),
    (0x02169, "X"),
    (0x0216A, "XI"),
    (0x0216B, "XII"),
    (0x0216C, "L"),
    (0x0216D, "C"),
    (0x0216E, "D"),
    (0x0216F, "M"),
    (0x02170, "i"),
    (0x02171, "ii"),
    (0x02172, "iii"),
    (0x02173, "iv"),
    (0x02174, "v"),
    (0x02175, "vi"),
    (0x02176, "vii"),
    (0x02177, "viii"),
    (0x02178, "ix"),
    (0x02179, "x"),
    (0x0217A, "xi"),
    (0x0217B, "xii"),
    (0x0217C, "l"),
    (0x0217D, "c"),
    (0x0217E, "d"),
    (0x0217F, "m"),
    (0x02C7C, "j"),
    (0x02C7D, "V"),
    (0x0A7F1, "S"),
    (0x0A7F2, "C"),
    (0x0A7F3, "F"),
    (0x0A7F4, "Q"),
    (0x0FB00, "ff"),
    (0x0FB01, "fi"),
    (0x0FB02, "fl"),
    (0x0FB03, "ffi"),
    (0x0FB04, "ffl"),
    (0x0FB05, "st"),
    (0x0FB06, "st"),
    (0x0FE33, "_"),
    (0x0FE34, "_"),
    (0x0FE4D, "_"),
    (0x0FE4E, "_"),
    (0x0FE4F, "_"),
    (0x0FF10, "0"),
    (0x0FF11, "1"),
    (0x0FF12, "2"),
    (0x0FF13, "3"),
    (0x0FF14, "4"),
    (0x0FF15, "5"),
    (0x0FF16, "6"),
    (0x0FF17, "7"),
    (0x0FF18, "8"),
    (0x0FF19, "9"),
    (0x0FF21, "A"),
    (0x0FF22, "B"),
    (0x0FF23, "C"),
    (0x0FF24, "D"),
    (0x0FF25, "E"),
    (0x0FF26, "F"),
    (0x0FF27, "G"),
    (0x0FF28, "H"),
    (0x0FF29, "I"),
    (0x0FF2A, "J"),
    (0x0FF2B, "K"),
    (0x0FF2C, "L"),
    (0x0FF2D, "M"),
    (0x0FF2E, "N"),
    (0x0FF2F, "O"),
    (0x0FF30, "P"),
    (0x0FF31, "Q"),
    (0x0FF32, "R"),
    (0x0FF33, "S"),
    (0x0FF34, "T"),
    (0x0FF35, "U"),
    (0x0FF36, "V"),
    (0x0FF37, "W"),
    (0x0FF38, "X"),
    (0x0FF39, "Y"),
    (0x0FF3A, "Z"),
    (0x0FF3F, "_"),
    (0x0FF41, "a"),
    (0x0FF42, "b"),
    (0x0FF43, "c"),
    (0x0FF44, "d"),
    (0x0FF45, "e"),
    (0x0FF46, "f"),
    (0x0FF47, "g"),
    (0x0FF48, "h"),
    (0x0FF49, "i"),
    (0x0FF4A, "j"),
    (0x0FF4B, "k"),
    (0x0FF4C, "l"),
    (0x0FF4D, "m"),
    (0x0FF4E, "n"),
    (0x0FF4F, "o"),
    (0x0FF50, "p"),
    (0x0FF51, "q"),
    (0x0FF52, "r"),
    (0x0FF53, "s"),
    (0x0FF54, "t"),
    (0x0FF55, "u"),
    (0x0FF56, "v"),
    (0x0FF57, "w"),
    (0x0FF58, "x"),
    (0x0FF59, "y"),
    (0x0FF5A, "z"),
    (0x107A5, "q"),
    (0x1CCF0, "0"),
    (0x1CCF1, "1"),
    (0x1CCF2, "2"),
    (0x1CCF3, "3"),
    (0x1CCF4, "4"),
    (0x1CCF5, "5"),
    (0x1CCF6, "6"),
    (0x1CCF7, "7"),
    (0x1CCF8, "8"),
    (0x1CCF9, "9"),
    (0x1D400, "A"),
    (0x1D401, "B"),
    (0x1D402, "C"),
    (0x1D403, "D"),
    (0x1D404, "E"),
    (0x1D405, "F"),
    (0x1D406, "G"),
    (0x1D407, "H"),
    (0x1D408, "I"),
    (0x1D409, "J"),
    (0x1D40A, "K"),
    (0x1D40B, "L"),
    (0x1D40C, "M"),
    (0x1D40D, "N"),
    (0x1D40E, "O"),
    (0x1D40F, "P"),
    (0x1D410, "Q"),
    (0x1D411, "R"),
    (0x1D412, "S"),
    (0x1D413, "T"),
    (0x1D414, "U"),
    (0x1D415, "V"),
    (0x1D416, "W"),
    (0x1D417, "X"),
    (0x1D418, "Y"),
    (0x1D419, "Z"),
    (0x1D41A, "a"),
    (0x1D41B, "b"),
    (0x1D41C, "c"),
    (0x1D41D, "d"),
    (0x1D41E, "e"),
    (0x1D41F, "f"),
    (0x1D420, "g"),
    (0x1D421, "h"),
    (0x1D422, "i"),
    (0x1D423, "j"),
    (0x1D424, "k"),
    (0x1D425, "l"),
    (0x1D426, "m"),
    (0x1D427, "n"),
    (0x1D428, "o"),
    (0x1D429, "p"),
    (0x1D42A, "q"),
    (0x1D42B, "r"),
    (0x1D42C, "s"),
    (0x1D42D, "t"),
    (0x1D42E, "u"),
    (0x1D42F, "v"),
    (0x1D430, "w"),
    (0x1D431, "x"),
    (0x1D432, "y"),
    (0x1D433, "z"),
    (0x1D434, "A"),
    (0x1D435, "B"),
    (0x1D436, "C"),
    (0x1D437, "D"),
    (0x1D438, "E"),
    (0x1D439, "F"),
    (0x1D43A, "G"),
    (0x1D43B, "H"),
    (0x1D43C, "I"),
    (0x1D43D, "J"),
    (0x1D43E, "K"),
    (0x1D43F, "L"),
    (0x1D440, "M"),
    (0x1D441, "N"),
    (0x1D442, "O"),
    (0x1D443, "P"),
    (0x1D444, "Q"),
    (0x1D445, "R"),
    (0x1D446, "S"),
    (0x1D447, "T"),
    (0x1D448, "U"),
    (0x1D449, "V"),
    (0x1D44A, "W"),
    (0x1D44B, "X"),
    (0x1D44C, "Y"),
    (0x1D44D, "Z"),
    (0x1D44E, "a"),
    (0x1D44F, "b"),
    (0x1D450, "c"),
    (0x1D451, "d"),
    (0x1D452, "e"),
    (0x1D453, "f"),
    (0x1D454, "g"),
    (0x1D456, "i"),
    (0x1D457, "j"),
    (0x1D458, "k"),
    (0x1D459, "l"),
    (0x1D45A, "m"),
    (0x1D45B, "n"),
    (0x1D45C, "o"),
    (0x1D45D, "p"),
    (0x1D45E, "q"),
    (0x1D45F, "r"),
    (0x1D460, "s"),
    (0x1D461, "t"),
    (0x1D462, "u"),
    (0x1D463, "v"),
    (0x1D464, "w"),
    (0x1D465, "x"),
    (0x1D466, "y"),
    (0x1D467, "z"),
    (0x1D468, "A"),
    (0x1D469, "B"),
    (0x1D46A, "C"),
    (0x1D46B, "D"),
    (0x1D46C, "E"),
    (0x1D46D, "F"),
    (0x1D46E, "G"),
    (0x1D46F, "H"),
    (0x1D470, "I"),
    (0x1D471, "J"),
    (0x1D472, "K"),
    (0x1D473, "L"),
    (0x1D474, "M"),
    (0x1D475, "N"),
    (0x1D476, "O"),
    (0x1D477, "P"),
    (0x1D478, "Q"),
    (0x1D479, "R"),
    (0x1D47A, "S"),
    (0x1D47B, "T"),
    (0x1D47C, "U"),
    (0x1D47D, "V"),
    (0x1D47E, "W"),
    (0x1D47F, "X"),
    (0x1D480, "Y"),
    (0x1D481, "Z"),
    (0x1D482, "a"),
    (0x1D483, "b"),
    (0x1D484, "c"),
    (0x1D485, "d"),
    (0x1D486, "e"),
    (0x1D487, "f"),
    (0x1D488, "g"),
    (0x1D489, "h"),
    (0x1D48A, "i"),
    (0x1D48B, "j"),
    (0x1D48C, "k"),
    (0x1D48D, "l"),
    (0x1D48E, "m"),
    (0x1D48F, "n"),
    (0x1D490, "o"),
    (0x1D491, "p"),
    (0x1D492, "q"),
    (0x1D493, "r"),
    (0x1D494, "s"),
    (0x1D495, "t"),
    (0x1D496, "u"),
    (0x1D497, "v"),
    (0x1D498, "w"),
    (0x1D499, "x"),
    (0x1D49A, "y"),
    (0x1D49B, "z"),
    (0x1D49C, "A"),
    (0x1D49E, "C"),
    (0x1D49F, "D"),
    (0x1D4A2, "G"),
    (0x1D4A5, "J"),
    (0x1D4A6, "K"),
    (0x1D4A9, "N"),
    (0x1D4AA, "O"),
    (0x1D4AB, "P"),
    (0x1D4AC, "Q"),
    (0x1D4AE, "S"),
    (0x1D4AF, "T"),
    (0x1D4B0, "U"),
    (0x1D4B1, "V"),
    (0x1D4B2, "W"),
    (0x1D4B3, "X"),
    (0x1D4B4, "Y"),
    (0x1D4B5, "Z"),
    (0x1D4B6, "a"),
    (0x1D4B7, "b"),
    (0x1D4B8, "c"),
    (0x1D4B9, "d"),
    (0x1D4BB, "f"),
    (0x1D4BD, "h"),
    (0x1D4BE, "i"),
    (0x1D4BF, "j"),
    (0x1D4C0, "k"),
    (0x1D4C1, "l"),
    (0x1D4C2, "m"),
    (0x1D4C3, "n"),
    (0x1D4C5, "p"),
    (0x1D4C6, "q"),
    (0x1D4C7, "r"),
    (0x1D4C8, "s"),
    (0x1D4C9, "t"),
    (0x1D4CA, "u"),
    (0x1D4CB, "v"),
    (0x1D4CC, "w"),
    (0x1D4CD, "x"),
    (0x1D4CE, "y"),
    (0x1D4CF, "z"),
    (0x1D4D0, "A"),
    (0x1D4D1, "B"),
    (0x1D4D2, "C"),
    (0x1D4D3, "D"),
    (0x1D4D4, "E"),
    (0x1D4D5, "F"),
    (0x1D4D6, "G"),
    (0x1D4D7, "H"),
    (0x1D4D8, "I"),
    (0x1D4D9, "J"),
    (0x1D4DA, "K"),
    (0x1D4DB, "L"),
    (0x1D4DC, "M"),
    (0x1D4DD, "N"),
    (0x1D4DE, "O"),
    (0x1D4DF, "P"),
    (0x1D4E0, "Q"),
    (0x1D4E1, "R"),
    (0x1D4E2, "S"),
    (0x1D4E3, "T"),
    (0x1D4E4, "U"),
    (0x1D4E5, "V"),
    (0x1D4E6, "W"),
    (0x1D4E7, "X"),
    (0x1D4E8, "Y"),
    (0x1D4E9, "Z"),
    (0x1D4EA, "a"),
    (0x1D4EB, "b"),
    (0x1D4EC, "c"),
    (0x1D4ED, "d"),
    (0x1D4EE, "e"),
    (0x1D4EF, "f"),
    (0x1D4F0, "g"),
    (0x1D4F1, "h"),
    (0x1D4F2, "i"),
    (0x1D4F3, "j"),
    (0x1D4F4, "k"),
    (0x1D4F5, "l"),
    (0x1D4F6, "m"),
    (0x1D4F7, "n"),
    (0x1D4F8, "o"),
    (0x1D4F9, "p"),
    (0x1D4FA, "q"),
    (0x1D4FB, "r"),
    (0x1D4FC, "s"),
    (0x1D4FD, "t"),
    (0x1D4FE, "u"),
    (0x1D4FF, "v"),
    (0x1D500, "w"),
    (0x1D501, "x"),
    (0x1D502, "y"),
    (0x1D503, "z"),
    (0x1D504, "A"),
    (0x1D505, "B"),
    (0x1D507, "D"),
    (0x1D508, "E"),
    (0x1D509, "F"),
    (0x1D50A, "G"),
    (0x1D50D, "J"),
    (0x1D50E, "K"),
    (0x1D50F, "L"),
    (0x1D510, "M"),
    (0x1D511, "N"),
    (0x1D512, "O"),
    (0x1D513, "P"),
    (0x1D514, "Q"),
    (0x1D516, "S"),
    (0x1D517, "T"),
    (0x1D518, "U"),
    (0x1D519, "V"),
    (0x1D51A, "W"),
    (0x1D51B, "X"),
    (0x1D51C, "Y"),
    (0x1D51E, "a"),
    (0x1D51F, "b"),
    (0x1D520, "c"),
    (0x1D521, "d"),
    (0x1D522, "e"),
    (0x1D523, "f"),
    (0x1D524, "g"),
    (0x1D525, "h"),
    (0x1D526, "i"),
    (0x1D527, "j"),
    (0x1D528, "k"),
    (0x1D529, "l"),
    (0x1D52A, "m"),
    (0x1D52B, "n"),
    (0x1D52C, "o"),
    (0x1D52D, "p"),
    (0x1D52E, "q"),
    (0x1D52F, "r"),
    (0x1D530, "s"),
    (0x1D531, "t"),
    (0x1D532, "u"),
    (0x1D533, "v"),
    (0x1D534, "w"),
    (0x1D535, "x"),
    (0x1D536, "y"),
    (0x1D537, "z"),
    (0x1D538, "A"),
    (0x1D539, "B"),
    (0x1D53B, "D"),
    (0x1D53C, "E"),
    (0x1D53D, "F"),
    (0x1D53E, "G"),
    (0x1D540, "I"),
    (0x1D541, "J"),
    (0x1D542, "K"),
    (0x1D543, "L"),
    (0x1D544, "M"),
    (0x1D546, "O"),
    (0x1D54A, "S"),
    (0x1D54B, "T"),
    (0x1D54C, "U"),
    (0x1D54D, "V"),
    (0x1D54E, "W"),
    (0x1D54F, "X"),
    (0x1D550, "Y"),
    (0x1D552, "a"),
    (0x1D553, "b"),
    (0x1D554, "c"),
    (0x1D555, "d"),
    (0x1D556, "e"),
    (0x1D557, "f"),
    (0x1D558, "g"),
    (0x1D559, "h"),
    (0x1D55A, "i"),
    (0x1D55B, "j"),
    (0x1D55C, "k"),
    (0x1D55D, "l"),
    (0x1D55E, "m"),
    (0x1D55F, "n"),
    (0x1D560, "o"),
    (0x1D561, "p"),
    (0x1D562, "q"),
    (0x1D563, "r"),
    (0x1D564, "s"),
    (0x1D565, "t"),
    (0x1D566, "u"),
    (0x1D567, "v"),
    (0x1D568, "w"),
    (0x1D569, "x"),
    (0x1D56A, "y"),
    (0x1D56B, "z"),
    (0x1D56C, "A"),
    (0x1D56D, "B"),
    (0x1D56E, "C"),
    (0x1D56F, "D"),
    (0x1D570, "E"),
    (0x1D571, "F"),
    (0x1D572, "G"),
    (0x1D573, "H"),
    (0x1D574, "I"),
    (0x1D575, "J"),
    (0x1D576, "K"),
    (0x1D577, "L"),
    (0x1D578, "M"),
    (0x1D579, "N"),
    (0x1D57A, "O"),
    (0x1D57B, "P"),
    (0x1D57C, "Q"),
    (0x1D57D, "R"),
    (0x1D57E, "S"),
    (0x1D57F, "T"),
    (0x1D580, "U"),
    (0x1D581, "V"),
    (0x1D582, "W"),
    (0x1D583, "X"),
    (0x1D584, "Y"),
    (0x1D585, "Z"),
    (0x1D586, "a"),
    (0x1D587, "b"),
    (0x1D588, "c"),
    (0x1D589, "d"),
    (0x1D58A, "e"),
    (0x1D58B, "f"),
    (0x1D58C, "g"),
    (0x1D58D, "h"),
    (0x1D58E, "i"),
    (0x1D58F, "j"),
    (0x1D590, "k"),
    (0x1D591, "l"),
    (0x1D592, "m"),
    (0x1D593, "n"),
    (0x1D594, "o"),
    (0x1D595, "p"),
    (0x1D596, "q"),
    (0x1D597, "r"),
    (0x1D598, "s"),
    (0x1D599, "t"),
    (0x1D59A, "u"),
    (0x1D59B, "v"),
    (0x1D59C, "w"),
    (0x1D59D, "x"),
    (0x1D59E, "y"),
    (0x1D59F, "z"),
    (0x1D5A0, "A"),
    (0x1D5A1, "B"),
    (0x1D5A2, "C"),
    (0x1D5A3, "D"),
    (0x1D5A4, "E"),
    (0x1D5A5, "F"),
    (0x1D5A6, "G"),
    (0x1D5A7, "H"),
    (0x1D5A8, "I"),
    (0x1D5A9, "J"),
    (0x1D5AA, "K"),
    (0x1D5AB, "L"),
    (0x1D5AC, "M"),
    (0x1D5AD, "N"),
    (0x1D5AE, "O"),
    (0x1D5AF, "P"),
    (0x1D5B0, "Q"),
    (0x1D5B1, "R"),
    (0x1D5B2, "S"),
    (0x1D5B3, "T"),
    (0x1D5B4, "U"),
    (0x1D5B5, "V"),
    (0x1D5B6, "W"),
    (0x1D5B7, "X"),
    (0x1D5B8, "Y"),
    (0x1D5B9, "Z"),
    (0x1D5BA, "a"),
    (0x1D5BB, "b"),
    (0x1D5BC, "c"),
    (0x1D5BD, "d"),
    (0x1D5BE, "e"),
    (0x1D5BF, "f"),
    (0x1D5C0, "g"),
    (0x1D5C1, "h"),
    (0x1D5C2, "i"),
    (0x1D5C3, "j"),
    (0x1D5C4, "k"),
    (0x1D5C5, "l"),
    (0x1D5C6, "m"),
    (0x1D5C7, "n"),
    (0x1D5C8, "o"),
    (0x1D5C9, "p"),
    (0x1D5CA, "q"),
    (0x1D5CB, "r"),
    (0x1D5CC, "s"),
    (0x1D5CD, "t"),
    (0x1D5CE, "u"),
    (0x1D5CF, "v"),
    (0x1D5D0, "w"),
    (0x1D5D1, "x"),
    (0x1D5D2, "y"),
    (0x1D5D3, "z"),
    (0x1D5D4, "A"),
    (0x1D5D5, "B"),
    (0x1D5D6, "C"),
    (0x1D5D7, "D"),
    (0x1D5D8, "E"),
    (0x1D5D9, "F"),
    (0x1D5DA, "G"),
    (0x1D5DB, "H"),
    (0x1D5DC, "I"),
    (0x1D5DD, "J"),
    (0x1D5DE, "K"),
    (0x1D5DF, "L"),
    (0x1D5E0, "M"),
    (0x1D5E1, "N"),
    (0x1D5E2, "O"),
    (0x1D5E3, "P"),
    (0x1D5E4, "Q"),
    (0x1D5E5, "R"),
    (0x1D5E6, "S"),
    (0x1D5E7, "T"),
    (0x1D5E8, "U"),
    (0x1D5E9, "V"),
    (0x1D5EA, "W"),
    (0x1D5EB, "X"),
    (0x1D5EC, "Y"),
    (0x1D5ED, "Z"),
    (0x1D5EE, "a"),
    (0x1D5EF, "b"),
    (0x1D5F0, "c"),
    (0x1D5F1, "d"),
    (0x1D5F2, "e"),
    (0x1D5F3, "f"),
    (0x1D5F4, "g"),
    (0x1D5F5, "h"),
    (0x1D5F6, "i"),
    (0x1D5F7, "j"),
    (0x1D5F8, "k"),
    (0x1D5F9, "l"),
    (0x1D5FA, "m"),
    (0x1D5FB, "n"),
    (0x1D5FC, "o"),
    (0x1D5FD, "p"),
    (0x1D5FE, "q"),
    (0x1D5FF, "r"),
    (0x1D600, "s"),
    (0x1D601, "t"),
    (0x1D602, "u"),
    (0x1D603, "v"),
    (0x1D604, "w"),
    (0x1D605, "x"),
    (0x1D606, "y"),
    (0x1D607, "z"),
    (0x1D608, "A"),
    (0x1D609, "B"),
    (0x1D60A, "C"),
    (0x1D60B, "D"),
    (0x1D60C, "E"),
    (0x1D60D, "F"),
    (0x1D60E, "G"),
    (0x1D60F, "H"),
    (0x1D610, "I"),
    (0x1D611, "J"),
    (0x1D612, "K"),
    (0x1D613, "L"),
    (0x1D614, "M"),
    (0x1D615, "N"),
    (0x1D616, "O"),
    (0x1D617, "P"),
    (0x1D618, "Q"),
    (0x1D619, "R"),
    (0x1D61A, "S"),
    (0x1D61B, "T"),
    (0x1D61C, "U"),
    (0x1D61D, "V"),
    (0x1D61E, "W"),
    (0x1D61F, "X"),
    (0x1D620, "Y"),
    (0x1D621, "Z"),
    (0x1D622, "a"),
    (0x1D623, "b"),
    (0x1D624, "c"),
    (0x1D625, "d"),
    (0x1D626, "e"),
    (0x1D627, "f"),
    (0x1D628, "g"),
    (0x1D629, "h"),
    (0x1D62A, "i"),
    (0x1D62B, "j"),
    (0x1D62C, "k"),
    (0x1D62D, "l"),
    (0x1D62E, "m"),
    (0x1D62F, "n"),
    (0x1D630, "o"),
    (0x1D631, "p"),
    (0x1D632, "q"),
    (0x1D633, "r"),
    (0x1D634, "s"),
    (0x1D635, "t"),
    (0x1D636, "u"),
    (0x1D637, "v"),
    (0x1D638, "w"),
    (0x1D639, "x"),
    (0x1D63A, "y"),
    (0x1D63B, "z"),
    (0x1D63C, "A"),
    (0x1D63D, "B"),
    (0x1D63E, "C"),
    (0x1D63F, "D"),
    (0x1D640, "E"),
    (0x1D641, "F"),
    (0x1D642, "G"),
    (0x1D643, "H"),
    (0x1D644, "I"),
    (0x1D645, "J"),
    (0x1D646, "K"),
    (0x1D647, "L"),
    (0x1D648, "M"),
    (0x1D649, "N"),
    (0x1D64A, "O"),
    (0x1D64B, "P"),
    (0x1D64C, "Q"),
    (0x1D64D, "R"),
    (0x1D64E, "S"),
    (0x1D64F, "T"),
    (0x1D650, "U"),
    (0x1D651, "V"),
    (0x1D652, "W"),
    (0x1D653, "X"),
    (0x1D654, "Y"),
    (0x1D655, "Z"),
    (0x1D656, "a"),
    (0x1D657, "b"),
    (0x1D658, "c"),
    (0x1D659, "d"),
    (0x1D65A, "e"),
    (0x1D65B, "f"),
    (0x1D65C, "g"),
    (0x1D65D, "h"),
    (0x1D65E, "i"),
    (0x1D65F, "j"),
    (0x1D660, "k"),
    (0x1D661, "l"),
    (0x1D662, "m"),
    (0x1D663, "n"),
    (0x1D664, "o"),
    (0x1D665, "p"),
    (0x1D666, "q"),
    (0x1D667, "r"),
    (0x1D668, "s"),
    (0x1D669, "t"),
    (0x1D66A, "u"),
    (0x1D66B, "v"),
    (0x1D66C, "w"),
    (0x1D66D, "x"),
    (0x1D66E, "y"),
    (0x1D66F, "z"),
    (0x1D670, "A"),
    (0x1D671, "B"),
    (0x1D672, "C"),
    (0x1D673, "D"),
    (0x1D674, "E"),
    (0x1D675, "F"),
    (0x1D676, "G"),
    (0x1D677, "H"),
    (0x1D678, "I"),
    (0x1D679, "J"),
    (0x1D67A, "K"),
    (0x1D67B, "L"),
    (0x1D67C, "M"),
    (0x1D67D, "N"),
    (0x1D67E, "O"),
    (0x1D67F, "P"),
    (0x1D680, "Q"),
    (0x1D681, "R"),
    (0x1D682, "S"),
    (0x1D683, "T"),
    (0x1D684, "U"),
    (0x1D685, "V"),
    (0x1D686, "W"),
    (0x1D687, "X"),
    (0x1D688, "Y"),
    (0x1D689, "Z"),
    (0x1D68A, "a"),
    (0x1D68B, "b"),
    (0x1D68C, "c"),
    (0x1D68D, "d"),
    (0x1D68E, "e"),
    (0x1D68F, "f"),
    (0x1D690, "g"),
    (0x1D691, "h"),
    (0x1D692, "i"),
    (0x1D693, "j"),
    (0x1D694, "k"),
    (0x1D695, "l"),
    (0x1D696, "m"),
    (0x1D697, "n"),
    (0x1D698, "o"),
    (0x1D699, "p"),
    (0x1D69A, "q"),
    (0x1D69B, "r"),
    (0x1D69C, "s"),
    (0x1D69D, "t"),
    (0x1D69E, "u"),
    (0x1D69F, "v"),
    (0x1D6A0, "w"),
    (0x1D6A1, "x"),
    (0x1D6A2, "y"),
    (0x1D6A3, "z"),
    (0x1D7CE, "0"),
    (0x1D7CF, "1"),
    (0x1D7D0, "2"),
    (0x1D7D1, "3"),
    (0x1D7D2, "4"),
    (0x1D7D3, "5"),
    (0x1D7D4, "6"),
    (0x1D7D5, "7"),
    (0x1D7D6, "8"),
    (0x1D7D7, "9"),
    (0x1D7D8, "0"),
    (0x1D7D9, "1"),
    (0x1D7DA, "2"),
    (0x1D7DB, "3"),
    (0x1D7DC, "4"),
    (0x1D7DD, "5"),
    (0x1D7DE, "6"),
    (0x1D7DF, "7"),
    (0x1D7E0, "8"),
    (0x1D7E1, "9"),
    (0x1D7E2, "0"),
    (0x1D7E3, "1"),
    (0x1D7E4, "2"),
    (0x1D7E5, "3"),
    (0x1D7E6, "4"),
    (0x1D7E7, "5"),
    (0x1D7E8, "6"),
    (0x1D7E9, "7"),
    (0x1D7EA, "8"),
    (0x1D7EB, "9"),
    (0x1D7EC, "0"),
    (0x1D7ED, "1"),
    (0x1D7EE, "2"),
    (0x1D7EF, "3"),
    (0x1D7F0, "4"),
    (0x1D7F1, "5"),
    (0x1D7F2, "6"),
    (0x1D7F3, "7"),
    (0x1D7F4, "8"),
    (0x1D7F5, "9"),
    (0x1D7F6, "0"),
    (0x1D7F7, "1"),
    (0x1D7F8, "2"),
    (0x1D7F9, "3"),
    (0x1D7FA, "4"),
    (0x1D7FB, "5"),
    (0x1D7FC, "6"),
    (0x1D7FD, "7"),
    (0x1D7FE, "8"),
    (0x1D7FF, "9"),
    (0x1FBF0, "0"),
    (0x1FBF1, "1"),
    (0x1FBF2, "2"),
    (0x1FBF3, "3"),
    (0x1FBF4, "4"),
    (0x1FBF5, "5"),
    (0x1FBF6, "6"),
    (0x1FBF7, "7"),
    (0x1FBF8, "8"),
    (0x1FBF9, "9"),
    // END NFKC_ASCII
];

#[cfg(test)]
mod tests {
    use super::*;

    fn js(code: &str) -> Option<String> {
        javascript(code, code).map(|spelled| spelled.text)
    }

    /// Each escape that spells an ASCII name character is that character, in both forms, in
    /// either case of hex digits and with leading zeros; every other form starting `\u` stays as
    /// written (Vesper's condition 2: `\\u0065` (an escaped backslash), `\u{}`, `\u00`,
    /// `\u{110000}`, an escape of a character past ASCII, an unclosed `\u{`, a value too long for
    /// 32 bits). What the pass writes is never read again: `\u005cu0065` (an escape of the
    /// backslash itself) stays as written, and no output byte starts another escape.
    #[test]
    fn the_decoder_reads_each_escape_once_and_only_ascii_name_characters() {
        for (code, read) in [
            ("\\u0065val(y)", "eval(y)"),
            ("\\u{65}val(y)", "eval(y)"),
            ("\\u{0000065}val(y)", "eval(y)"),
            ("ev\\u0061l(y)", "eval(y)"),
            ("\\u0045\\u{5f}\\u0024", "E_$"),
            ("x\\u0030", "x0"),
        ] {
            assert_eq!(js(code).as_deref(), Some(read), "{code}");
        }
        for code in [
            "\\\\u0065val(y)",
            "\\u{}eval(y)",
            "\\u00 val(y)",
            "\\u65val(y)",
            "\\u{110000}val(y)",
            "\\u{110065}val(y)",
            "\\u{100000065}val(y)",
            "\\u{65val(y)",
            "\\u00e9eval(y)",
            "\\u{e9}eval(y)",
            "\\u005cu0065val(y)",
            "\\u0022eval(y)",
            "x\\",
            "\\u",
            "\\u{",
        ] {
            assert_eq!(
                js(code),
                None,
                "{code}: no escape of an ASCII name character"
            );
        }
        // three backslashes: an escaped backslash, then an escape
        assert_eq!(js("\\\\\\u0065").as_deref(), Some("\\\\e"));
    }

    /// The marks say which bytes the pass wrote, and the raw line gets the same replacements at
    /// the same places, with what the view cut off (a comment) after them as written.
    #[test]
    fn the_marks_and_the_raw_line_follow_the_replacements() {
        let spelled = javascript(
            "\\u0072equire(\"child_process\")",
            "\\u0072equire(\"child_process\")",
        )
        .expect("an escape");
        assert_eq!(spelled.text, "require(\"child_process\")");
        assert_eq!(spelled.changed[..2], [true, false]);
        assert_eq!(spelled.raw.as_deref(), Some("require(\"child_process\")"));
        // the view blanks a string and cuts a comment; the raw line keeps both
        let raw = "\\u0072equire(\"x\") // note";
        let view = "\\u0072equire(\" \") ";
        let spelled = javascript(view, raw).expect("an escape");
        assert_eq!(spelled.raw.as_deref(), Some("require(\"x\") // note"));
        // where the raw line does not hold the escape where the view does, no raw line
        assert_eq!(
            javascript("\\u0065val(y)", "eval(y)").and_then(|s| s.raw),
            None
        );
        let folded = python("r = \u{ff45}val(y)").expect("a fold");
        assert_eq!(folded.text, "r = eval(y)");
        assert_eq!(folded.changed.len(), folded.text.len());
        assert_eq!(folded.changed[4..6], [true, false]);
        assert_eq!(folded.raw, None);
        assert_eq!(python("r = eval(y) # \u{e9}"), None);
    }

    /// Whether a marked token's literal parts stand as written: a name part may be another
    /// spelling, a keyword or `True` may not. (The marks are made by hand here: a line that
    /// spells a keyword gets no second reading at all, below.)
    #[test]
    fn literal_parts_stand_as_written() {
        // `raise NotImplementedError` with the marks of one spelled byte at `at`
        let kept = |marked: &str, at: usize| {
            let mut changed = vec![false; "raise NotImplementedError".len()];
            changed[at] = true;
            literals_kept(marked, 0, &changed)
        };
        assert!(kept("raise {NotImplementedError}", 6));
        assert!(!kept("raise {NotImplementedError}", 0));
        assert!(
            !kept("raise {NotImplementedError}", 5),
            "the blank is literal too"
        );
        assert!(marks("{os}.{exec}*", "os.exec*"));
        assert!(!marks("{os}.{exec}*", "os.exec("));
        let folded = python("r = \u{ff45}val(y)").expect("a fold");
        assert!(literals_kept("{eval}(", 4, &folded.changed));
    }

    /// A line on which the pass would spell a keyword of the language gets no second reading
    /// (Python 3.15.2 refuses `ｄef` and `ａsync def`; node v24.22.1 an escaped `new`): a
    /// keyword spelled anywhere on it, `True` too; a soft keyword (`ｍatch`) is a name.
    #[test]
    fn a_line_that_spells_a_keyword_gets_no_second_reading() {
        for line in [
            "\u{ff52}aise NotImplementedError",
            "\u{ff41}sync def \u{ff54}est_x(): pass",
            "assert \u{ff34}rue",
            "x = \u{ff41}nd; \u{ff45}val(y)",
        ] {
            assert_eq!(python(line), None, "{line}");
        }
        assert!(python("\u{ff4d}atch = \u{ff45}val(y)").is_some());
        for line in [
            "r = \\u006eew Function(\"x\")",
            "x.\\u0069f = \\u0065val(y)",
        ] {
            assert_eq!(javascript(line, line), None, "{line}");
        }
        assert!(javascript("x.\\u0069ff = \\u0065val(y)", "").is_some());
    }

    /// The table ascends (the search needs it), every character in it is past ASCII, and no
    /// character's text is longer than twice its UTF-8 length: the bound of the module's
    /// documentation. The longest is four letters for three bytes (`Ⅷ`, U+2167).
    #[test]
    fn the_fold_table_ascends_and_keeps_its_bound() {
        assert!(ascends(NFKC_ASCII));
        let mut longest = (0, 1);
        for &(point, text) in NFKC_ASCII {
            let c = char::from_u32(point).expect("a character");
            assert!(!c.is_ascii(), "U+{point:04X}");
            assert!(
                !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "U+{point:04X}: {text:?}"
            );
            assert!(text.len() <= 2 * c.len_utf8(), "U+{point:04X}: {text:?}");
            if text.len() * longest.1 > longest.0 * c.len_utf8() {
                longest = (text.len(), c.len_utf8());
            }
        }
        assert_eq!(longest, (4, 3));
        assert_eq!(fold('\u{2167}'), Some("VIII"));
        assert_eq!(fold('e'), None);
    }

    /// The table is what Python 3.15.2 answers for every character (a reference that is not
    /// this table: `fixtures/unicode/nfkc-ascii-cpython.txt`, printed by
    /// `scripts/nfkc_ascii_cpython.py` from `unicodedata.normalize("NFKC")`, Unicode 17.0.0),
    /// but for the three characters Unicode 18.0.0 adds (U+209D, U+209E, U+209F: subscript w,
    /// y, z), which that Python refuses in a name: a stated skew, a false item at most.
    #[test]
    fn the_fold_table_is_cpython_s_answer_but_for_unicode_18() {
        let reference = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/unicode/nfkc-ascii-cpython.txt"
        ));
        let mut lines = reference.lines();
        assert!(
            lines
                .next()
                .is_some_and(|head| head.contains("CPython 3.15.2 (unicodedata 17.0.0)")),
            "the reference names the Python that wrote it"
        );
        let python: Vec<(u32, &str)> = lines
            .map(|line| {
                let (point, text) = line.split_once(' ').expect("a row");
                (u32::from_str_radix(point, 16).expect("hex"), text)
            })
            .collect();
        let ours: Vec<(u32, &str)> = NFKC_ASCII
            .iter()
            .copied()
            .filter(|(point, _)| !(0x209D..=0x209F).contains(point))
            .collect();
        assert_eq!(python.len(), 941);
        assert_eq!(ours, python);
        assert_eq!(
            NFKC_ASCII
                .iter()
                .filter(|(point, _)| (0x209D..=0x209F).contains(point))
                .count(),
            3
        );
    }
}
