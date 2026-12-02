// DDF lane DS (2026-12-02): a request's JSON is parsed only when a linear scan bounds what the parse
// allocates. Design/status: docs/OPERATIONS_AND_DAEMON.md#concurrency
//! What parsing one request line into JSON values can allocate, read before the parse by a linear
//! scan that allocates nothing.
//!
//! Before 0.11.2 every line was parsed whole into `serde_json::Value`s before any memory bound: a
//! 79 MiB line of `[0,0,…]` (two bytes a value, 32 bytes a `Value`) took the daemon to 2.67 GB, and
//! two such lines to 5.34 GB, while the in-flight budget counted 83 MB (lane DS, DS-2). The scan
//! counts what the parse builds from the line: each string's bytes, each array's buffer, each
//! object's tree nodes, and the parser's buffer for a string with escapes. It is an upper bound: a
//! test holds it at or above what a counting allocator sees for every shape it builds, and it does
//! not decide whether the line is valid JSON (the parser does, as before).
//!
//! A line is parsed only when its bound is at most [`MAX_PARSE_FACTOR`] times its length plus
//! [`PARSE_ALLOWANCE`], and at most [`MAX_PARSE_BYTES`]. So before admission a request holds its
//! line and at most `MAX_PARSE_BYTES` (256 MiB) of parsed form: 336 MiB with an 80 MiB line,
//! 4.2 times the request limit. A patch, the largest thing a request carries, is one string: its
//! bound is about three times its length (the string and the parser's escape buffer, which grows
//! by doubling).

use serde_json::Value;

/// A line may parse into at most this many times its length (plus [`PARSE_ALLOWANCE`]).
pub const MAX_PARSE_FACTOR: usize = 8;
/// What any line may parse into beyond [`MAX_PARSE_FACTOR`] times its length: room for a request
/// of many small objects, which parse into up to 30 times their bytes (an object's tree node is
/// 728 bytes): `findings.verify` with its 10,000 findings (`MAX_FINDINGS`) of two short members
/// each parses into about 7.8 MB. With 1 MiB here such a request was refused (measured on the
/// release binary, where 0.11.1 answered it).
pub const PARSE_ALLOWANCE: usize = 16 * 1024 * 1024;
/// The most any one line may parse into: three times the 80 MiB request limit (a patch string at
/// the limit and the parser's buffer for it), plus [`PARSE_ALLOWANCE`].
pub const MAX_PARSE_BYTES: usize = 3 * crate::serve::MAX_REQUEST_BYTES + PARSE_ALLOWANCE;

/// The deepest nesting the parser accepts is 127 (`serde_json`'s recursion limit, 128); the scan
/// stops where the parser stops.
const MAX_DEPTH: usize = 128;

/// The bound the scan found for one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseBound {
    /// The parsed values (strings, array buffers, object nodes), held until the request ends.
    pub tree: usize,
    /// The parser's buffer for strings with escapes, freed when the parse ends.
    pub scratch: usize,
}

impl ParseBound {
    /// Everything the parse may hold at once.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.tree.saturating_add(self.scratch)
    }

    /// The most a line of `line_bytes` may parse into.
    #[must_use]
    pub const fn limit(line_bytes: usize) -> usize {
        let scaled = line_bytes
            .saturating_mul(MAX_PARSE_FACTOR)
            .saturating_add(PARSE_ALLOWANCE);
        if scaled < MAX_PARSE_BYTES {
            scaled
        } else {
            MAX_PARSE_BYTES
        }
    }
}

/// The refusal of a line whose parse would be over [`ParseBound::limit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooDense {
    pub bound: ParseBound,
    pub line_bytes: usize,
}

impl std::fmt::Display for TooDense {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "request's JSON would take up to {} bytes to parse, over the {}-byte limit for a {}-byte line ({} times its length plus {}, at most {}); send fewer values",
            self.bound.total(),
            ParseBound::limit(self.line_bytes),
            self.line_bytes,
            MAX_PARSE_FACTOR,
            PARSE_ALLOWANCE,
            MAX_PARSE_BYTES
        )
    }
}

/// The bound of `line`, or [`TooDense`] when it is over the line's limit.
///
/// # Errors
/// [`TooDense`] when the bound is over [`ParseBound::limit`] for the line's length.
pub fn check(line: &str) -> Result<ParseBound, TooDense> {
    let bound = scan(line.as_bytes());
    if bound.total() > ParseBound::limit(line.len()) {
        Err(TooDense {
            bound,
            line_bytes: line.len(),
        })
    } else {
        Ok(bound)
    }
}

#[derive(Clone, Copy)]
enum Open {
    Array(usize),
    Object(usize),
}

/// The bytes of one `Vec<Value>` of `n` values built by pushing: its capacity, which starts at 4
/// and doubles.
fn array_bytes(n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    n.checked_next_power_of_two()
        .unwrap_or(usize::MAX)
        .max(4)
        .saturating_mul(std::mem::size_of::<Value>())
}

/// The bytes of one `serde_json::Map` of `m` members. Without `preserve_order` it is a `BTreeMap`
/// whose nodes hold 11 entries, every node but the root at least 5 (`MIN_LEN`): at most
/// `(m - 1) / 5 + 1` nodes, each counted at the size of an internal node (its 11 keys and values,
/// 12 child pointers and a header). With `preserve_order` it is an `IndexMap`, whose entries and
/// index table are below that per member too; the counting-allocator test holds either.
fn object_bytes(m: usize) -> usize {
    if m == 0 {
        return 0;
    }
    let entry = std::mem::size_of::<String>() + std::mem::size_of::<Value>();
    let node = 16 + 11 * entry + 12 * std::mem::size_of::<usize>();
    ((m - 1) / 5 + 1).saturating_mul(node)
}

/// A value begins: it takes a slot in the array that holds it (an object counts its members at
/// `:`, so a value in an object, or a key, adds nothing here).
fn count_value(open: &mut [Open; MAX_DEPTH], depth: usize) {
    if let Some(Open::Array(n)) = depth.checked_sub(1).map(|top| &mut open[top]) {
        *n = n.saturating_add(1);
    }
}

/// The scan. Strings are read to their closing quote (a backslash takes the next byte with it);
/// every other byte outside a string is structure or part of a scalar, which allocates nothing.
/// Malformed input is not refused here: the bound counts every token, which is at least what the
/// parser builds before it stops.
#[must_use]
pub fn scan(line: &[u8]) -> ParseBound {
    let mut open = [Open::Array(0); MAX_DEPTH];
    let mut depth = 0usize;
    let mut tree = 0usize;
    let mut longest_escaped = 0usize;
    let mut i = 0usize;
    let close = |open: Open| match open {
        Open::Array(n) => array_bytes(n),
        Open::Object(m) => object_bytes(m),
    };
    while let Some(&byte) = line.get(i) {
        match byte {
            b'"' => {
                let start = i + 1;
                let mut j = start;
                let mut escaped = false;
                // To the next quote or backslash at a time (a patch is one long string).
                while let Some(at) = line
                    .get(j..)
                    .and_then(|rest| rest.iter().position(|b| matches!(b, b'"' | b'\\')))
                {
                    j += at;
                    if line[j] == b'"' {
                        break;
                    }
                    escaped = true;
                    j += 2;
                }
                if line.get(j) != Some(&b'"') {
                    j = j.max(line.len());
                }
                let raw = j.min(line.len()) - start;
                // A value in an array takes a slot there; a key, or a value in an object, is
                // counted with its member at `:`. Either way its bytes, decoded to at most their
                // raw length, are a String of their own.
                count_value(&mut open, depth);
                tree = tree.saturating_add(raw);
                if escaped {
                    longest_escaped = longest_escaped.max(raw);
                }
                i = j + 1;
            }
            b'[' | b'{' => {
                count_value(&mut open, depth);
                if depth == MAX_DEPTH {
                    // The parser refuses this nesting and stops here.
                    break;
                }
                open[depth] = if byte == b'[' {
                    Open::Array(0)
                } else {
                    Open::Object(0)
                };
                depth += 1;
                i += 1;
            }
            b']' | b'}' => {
                if let Some(top) = depth.checked_sub(1) {
                    tree = tree.saturating_add(close(open[top]));
                    depth = top;
                }
                i += 1;
            }
            b':' => {
                if let Some(Open::Object(m)) = depth.checked_sub(1).map(|top| &mut open[top]) {
                    *m = m.saturating_add(1);
                }
                i += 1;
            }
            b'-' | b'0'..=b'9' | b't' | b'f' | b'n' => {
                count_value(&mut open, depth);
                i += 1;
                while line
                    .get(i)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
                {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    // Containers left open (a line cut short, or nesting the parser refuses) were built as far.
    for held in &open[..depth] {
        tree = tree.saturating_add(close(*held));
    }
    ParseBound {
        tree,
        // `Vec<u8>` doubling: at most twice the longest escaped string, at least 8 bytes.
        scratch: if longest_escaped == 0 {
            0
        } else {
            longest_escaped.saturating_mul(2).max(8)
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The heap of a parsed value, read from the value itself: each string's and each array's
    /// capacity as the parser left it, and each map's nodes by the B-tree bound (`object_bytes`;
    /// the nodes themselves cannot be seen without unsafe code, which the workspace forbids).
    fn walk(value: &Value) -> usize {
        match value {
            Value::String(s) => s.capacity(),
            Value::Array(items) => {
                items.capacity() * std::mem::size_of::<Value>()
                    + items.iter().map(walk).sum::<usize>()
            }
            Value::Object(map) => {
                object_bytes(map.len())
                    + map
                        .iter()
                        .map(|(k, v)| k.capacity() + walk(v))
                        .sum::<usize>()
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        }
    }

    fn shapes() -> Vec<(&'static str, String)> {
        let n = 5_000;
        let repeat = |item: &str| vec![item; n].join(",");
        let health = |params: String| format!(r#"{{"method":"daemon.health","params":{params}}}"#);
        vec![
            ("zeros", health(format!("[{}]", repeat("0")))),
            ("small strings", health(format!("[{}]", repeat(r#""a""#)))),
            ("empty arrays", health(format!("[{}]", repeat("[]")))),
            ("empty objects", health(format!("[{}]", repeat("{}")))),
            (
                "one-member objects",
                health(format!("[{}]", repeat(r#"{"k":1}"#))),
            ),
            (
                "three to five",
                health(format!(
                    "[{}]",
                    repeat("[1,2,3]") + "," + &repeat("[1,2,3,4,5]")
                )),
            ),
            (
                "distinct keys",
                health(format!(
                    "{{{}}}",
                    (0..n)
                        .map(|i| format!(r#""{i:x}":0"#))
                        .collect::<Vec<_>>()
                        .join(",")
                )),
            ),
            (
                "keys in reverse order, spaced",
                health(format!(
                    "{{ {} }}",
                    (0..n)
                        .rev()
                        .map(|i| format!(r#""{i:08}" : [ ]"#))
                        .collect::<Vec<_>>()
                        .join(" , ")
                )),
            ),
            (
                "repeated key",
                health(format!("{{{}}}", repeat(r#""k":"vvvv""#))),
            ),
            (
                "deep nesting",
                health(format!("{}{}", "[".repeat(120), "]".repeat(120))),
            ),
            (
                "nested arrays",
                health(format!("[{}]", repeat("[[0,[1,2,3,4,5]],[]]"))),
            ),
            (
                "one long string",
                health(format!(r#"{{"x":"{}"}}"#, "a".repeat(100_000))),
            ),
            (
                "a quote escaped",
                health(format!(r#"{{"x":"{}"}}"#, r#"a\"b"#.repeat(10_000))),
            ),
            (
                "a backslash at the end of a string",
                health(format!(r#"["{}"]"#, r"\\".repeat(10_000))),
            ),
            (
                "unicode escapes",
                health(format!(r#"["{}"]"#, r"é😀".repeat(5_000))),
            ),
            (
                "long id",
                format!(
                    r#"{{"id":"{}","method":"daemon.health"}}"#,
                    "i".repeat(50_000)
                ),
            ),
            ("numbers", health(format!("[{}]", repeat("-1.5e300")))),
            (
                "literals",
                health(format!("[{}]", repeat("true,false,null"))),
            ),
        ]
    }

    /// DS-2: the scan's bound on the parsed values is at least what the parser built, read from
    /// the parsed value, for the shapes that amplify and the encodings that could confuse a scan
    /// (escaped quotes, a backslash before a closing quote, keys and values, spaces).
    #[test]
    fn the_scan_bounds_the_values_the_parser_builds() {
        for (name, line) in shapes() {
            let bound = scan(line.as_bytes());
            let parsed: Value = serde_json::from_str(&line).expect(name);
            let built = walk(&parsed);
            assert!(
                bound.tree >= built,
                "{name}: built {built}, bound {bound:?}"
            );
            // Not loose either, but for a repeated key (each counted, one kept) the bound is within
            // what escapes save (a `\u` escape of 6 bytes decodes to at least 2).
            if name != "repeated key" {
                assert!(
                    bound.tree <= 3 * built + 8192,
                    "{name}: built {built}, bound {bound:?}"
                );
            }
        }
    }

    /// The parser stops where the scan stops: nesting past its limit is refused by the parser, and
    /// a line cut short is counted as far as it goes, containers left open included.
    #[test]
    fn nesting_past_the_parser_limit_and_a_cut_line_are_bounded_as_far_as_read() {
        let deep = format!("[{}", "[".repeat(1_000_000));
        assert!(serde_json::from_str::<Value>(&deep).is_err());
        assert!(scan(deep.as_bytes()).tree <= MAX_DEPTH * 4 * std::mem::size_of::<Value>());
        let cut = format!("[{}", vec!["0"; 1000].join(","));
        assert_eq!(
            scan(cut.as_bytes()).tree,
            1024 * std::mem::size_of::<Value>()
        );
    }

    /// The parser's escape buffer: a string with an escape is decoded through it (at most twice
    /// the longest such string, the buffer growing by doubling); one without is not.
    #[test]
    fn the_escape_buffer_is_counted_for_escaped_strings_only() {
        assert_eq!(scan(br#"["plain"]"#).scratch, 0);
        assert_eq!(scan(br#"["a\nb","c"]"#).scratch, 8);
        assert_eq!(
            scan(format!(r#"["{}\n"]"#, "a".repeat(100)).as_bytes()).scratch,
            204
        );
    }

    /// DS-2: the limit, stated once: a line parses into at most 8 times its length plus 16 MiB,
    /// and at most 256 MiB (three times the 80 MiB line limit plus 16 MiB). The shapes that
    /// amplify are refused beyond a few MB; a patch (one string) never is, nor 10,000 findings of
    /// two short members (`findings.verify`'s most).
    #[test]
    fn a_line_too_dense_to_parse_is_refused_and_a_patch_is_not() {
        assert_eq!(MAX_PARSE_FACTOR, 8);
        assert_eq!(PARSE_ALLOWANCE, 16 << 20);
        assert_eq!(MAX_PARSE_BYTES, 256 << 20);
        assert_eq!(ParseBound::limit(1 << 30), MAX_PARSE_BYTES);
        assert_eq!(ParseBound::limit(100), 800 + (16 << 20));
        let zeros = format!(
            r#"{{"method":"daemon.health","params":[{}]}}"#,
            vec!["0"; 1_100_000].join(",")
        );
        let refused = check(&zeros).expect_err("2.2 MB of zeros parse into 64 MiB of values");
        assert!(
            refused.to_string().contains("send fewer values"),
            "{refused}"
        );
        let fewer = format!(
            r#"{{"method":"daemon.health","params":[{}]}}"#,
            vec!["0"; 500_000].join(",")
        );
        assert!(
            check(&fewer).is_ok(),
            "16 MiB of values, within the allowance"
        );
        let findings = format!(
            r#"{{"method":"findings.verify","params":{{"patch":"","findings":[{}]}}}}"#,
            vec![r#"{"path":"a","line":1}"#; 10_000].join(",")
        );
        assert!(check(&findings).is_ok(), "10,000 two-member findings parse");
        let patch = format!(
            r#"{{"method":"diff.plan","params":{{"patch":"{}"}}}}"#,
            "+line\\n".repeat(200_000)
        );
        let bound = check(&patch).expect("a patch line parses");
        assert!(
            bound.total() <= 3 * patch.len() + 4096,
            "{bound:?} for {}",
            patch.len()
        );
        // The largest patch line: 80 MiB of string is within the absolute limit.
        let edge = scan(
            format!(
                r#"{{"method":"diff.plan","params":{{"patch":"{}\n"}}}}"#,
                "a".repeat(crate::serve::MAX_REQUEST_BYTES - 64)
            )
            .as_bytes(),
        );
        assert!(edge.total() <= MAX_PARSE_BYTES, "{edge:?}");
    }
}
