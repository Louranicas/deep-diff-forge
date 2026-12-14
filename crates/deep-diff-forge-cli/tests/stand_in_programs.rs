//! KI-443. A tripwire for possible in-process writes of stand-in programs.
//!
//! If another test thread forks while a program file is open for writing,
//! the child can inherit the writable descriptor. Starting the program can
//! then fail with ETXTBSY, as seen in GATE-3's streamed-listing test.
//! The repaired helpers wait for a child to write the executable and set
//! its mode. The test process may write to a pipe, but it does not open
//! the executable for writing.
//!
//! This scan covers Rust source under `crates/` and `fuzz/`, including
//! production code. It looks for `fs::write(` and `File::create(` in masked
//! source and checks the original argument text for the exact marker `#!/`.
//! It also looks for a later `set_permissions(` or `chmod(` with the same
//! normalized first argument and an apparent execute bit in an octal digit
//! run. It looks back to the last recognized `fn ` marker. This second rule
//! skips a write if its second argument masks to whitespace and the original
//! argument contains no `#!`.
//!
//! A script under review that is never started can trigger the marker rule,
//! even without an execute bit. So can a comment inside the arguments.
//! Matching path spellings can refer to different files. Review each match.
//! Each `NOT_STARTED` entry must identify exactly one reviewed marker finding.
//!
//! A rewrite using `#! /bin/sh` with a space and no mode call can go unseen.
//! Other blind spots include aliases, different spellings of one path, split
//! helpers, variable or underscored modes, `fs::copy` and `OpenOptions`.
//! A pass means the controls passed and no unexempted match remained in
//! the scanned files. The scan cannot establish which files are executed.

use std::path::{Path, PathBuf};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The rule a finding comes from, independent of its diagnostic words.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Rule {
    /// `fs::write(` or `File::create(` whose original argument text holds `#!/`.
    Marker,
    /// An execute-mode `set_permissions(` or `chmod(` of a path written earlier in the same `fn`.
    Mode,
}

impl Rule {
    fn what(self) -> &'static str {
        match self {
            Rule::Marker => {
                "has #!/ in the original argument text of a possible write or create call"
            }
            Rule::Mode => "matches an earlier write or create and a possible execute-mode call",
        }
    }
}

/// One match: its line, the name of the `fn` it follows, its first argument's spelling, its rule.
#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Finding {
    line: usize,
    function: String,
    path: String,
    rule: Rule,
}

/// A reviewed marker finding that is not a program: (file, function, first argument, why).
struct Reviewed {
    file: &'static str,
    function: &'static str,
    path: &'static str,
    why: &'static str,
}

/// Reviewed staging write in `repo_scripts::tool`. Require exactly one matching marker finding.
const NOT_STARTED: [Reviewed; 1] = [Reviewed {
    file: "crates/deep-diff-forge-cli/tests/repo_scripts.rs",
    function: "tool",
    path: "staged",
    why: "a staging file: `install`, a child process, makes the program from it (lane TESTS-2, row 6)",
}];

/// Collect regular .rs files depth first, sorting each directory and skipping links, target and hidden directories.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("");
        let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
        if kind.is_dir() && name != "target" && !name.starts_with('.') {
            rust_files(&path, out);
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Return the exclusive end of a recognized comment or quoted form at byte i, if any.
fn skipped_from(text: &str, i: usize) -> Option<usize> {
    let b = text.as_bytes();
    let rest = &b[i..];
    let after_ident = i > 0 && is_ident(b[i - 1]);
    if rest.starts_with(b"//") {
        return Some(text[i..].find('\n').map_or(b.len(), |n| i + n));
    }
    if rest.starts_with(b"/*") {
        let (mut depth, mut j) = (0_usize, i);
        while j < b.len() {
            if b[j..].starts_with(b"/*") {
                depth += 1;
                j += 2;
            } else if b[j..].starts_with(b"*/") {
                depth -= 1;
                j += 2;
                if depth == 0 {
                    return Some(j);
                }
            } else {
                j += 1;
            }
        }
        return Some(b.len());
    }
    if !after_ident {
        // a raw string: r"…", r#"…"#, br"…"
        let mut j = i + usize::from(b[i] == b'b');
        if b.get(j) == Some(&b'r') {
            j += 1;
            let hashes = b[j..].iter().take_while(|c| **c == b'#').count();
            if b.get(j + hashes) == Some(&b'"') {
                let close = format!("\"{}", "#".repeat(hashes));
                let body = j + hashes + 1;
                return Some(
                    text[body..]
                        .find(&close)
                        .map_or(b.len(), |n| body + n + close.len()),
                );
            }
        }
    }
    if b[i] == b'"' || (rest.starts_with(b"b\"") && !after_ident) {
        let mut j = i + if b[i] == b'"' { 1 } else { 2 };
        while j < b.len() && b[j] != b'"' {
            j += if b[j] == b'\\' { 2 } else { 1 };
        }
        return Some((j + 1).min(b.len()));
    }
    if b[i] == b'\'' {
        if b.get(i + 1) == Some(&b'\\') {
            let close = text.get(i + 3..).and_then(|rest| rest.find('\''));
            return Some(close.map_or(b.len(), |n| i + 3 + n + 1));
        }
        let width = text[i + 1..].chars().next().map_or(1, char::len_utf8);
        if b.get(i + 1 + width) == Some(&b'\'') {
            return Some(i + 2 + width);
        }
    }
    None
}

/// Mask recognized comments and quoted forms with spaces, preserving byte offsets and LF bytes.
fn code_of(text: &str) -> Vec<u8> {
    let mut code = text.as_bytes().to_vec();
    let mut i = 0;
    while i < code.len() {
        match skipped_from(text, i) {
            Some(end) => {
                for c in &mut code[i..end] {
                    if *c != b'\n' {
                        *c = b' ';
                    }
                }
                i = end;
            }
            None => i += 1,
        }
    }
    code
}

/// A textual match with its start offset and apparent argument ranges.
struct Call {
    at: usize,
    args: Vec<(usize, usize)>,
}

/// Find literal marker matches, skipping ASCII identifier continuations and apparent fn declarations. Split arguments by bracket depth.
fn calls(code: &[u8], name: &str) -> Vec<Call> {
    let name = name.as_bytes();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(n) = code[from..].windows(name.len()).position(|w| w == name) {
        let at = from + n;
        from = at + 1;
        if (at > 0 && is_ident(code[at - 1])) || code[..at].trim_ascii_end().ends_with(b"fn") {
            continue;
        }
        let (mut depth, mut start, mut args) = (0_usize, at + name.len(), Vec::new());
        for (j, c) in code.iter().enumerate().skip(start - 1) {
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        args.push((start, j));
                        break;
                    }
                }
                b',' if depth == 1 => {
                    args.push((start, j));
                    start = j + 1;
                }
                _ => {}
            }
        }
        found.push(Call { at, args });
    }
    found
}

/// Remove whitespace and all leading ampersands from the argument spelling.
fn spelled(text: &str, (from, to): (usize, usize)) -> String {
    let joined: String = text[from..to].split_whitespace().collect();
    joined.trim_start_matches('&').to_owned()
}

/// Check the initial uninterrupted octal digits after a recognized 0o prefix for an execute bit.
fn has_execute_bit(code: &[u8]) -> bool {
    (0..code.len()).any(|i| {
        code[i..].starts_with(b"0o")
            && (i == 0 || !is_ident(code[i - 1]))
            && std::str::from_utf8(&code[i + 2..])
                .ok()
                .map(|rest| &rest[..rest.find(|c: char| !c.is_digit(8)).unwrap_or(rest.len())])
                .and_then(|digits| u32::from_str_radix(digits, 8).ok())
                .is_some_and(|mode| mode & 0o111 != 0)
    })
}

/// What the member finds in one file's `text`, in line order.
fn findings(text: &str) -> Vec<Finding> {
    let code = code_of(text);
    let line = |at: usize| 1 + text[..at].matches('\n').count();
    let items: Vec<usize> = calls(&code, "fn ").iter().map(|c| c.at).collect();
    let item_of = |at: usize| items.iter().copied().filter(|i| *i < at).max();
    let function = |at: usize| {
        item_of(at).map_or_else(String::new, |item| {
            let name = &code[item + 3..];
            let name = &name[name.iter().take_while(|c| c.is_ascii_whitespace()).count()..];
            String::from_utf8_lossy(&name[..name.iter().take_while(|c| is_ident(**c)).count()])
                .into_owned()
        })
    };
    let mut writes = calls(&code, "fs::write(");
    writes.extend(calls(&code, "File::create("));
    let mut found = Vec::new();
    for w in &writes {
        if let (Some(first), Some(last)) = (w.args.first(), w.args.last())
            && text[first.0..last.1].contains("#!/")
        {
            found.push(Finding {
                line: line(w.at),
                function: function(w.at),
                path: spelled(text, *first),
                rule: Rule::Marker,
            });
        }
    }
    for name in ["set_permissions(", "chmod("] {
        for m in calls(&code, name) {
            let (Some(first), Some(last)) = (m.args.first(), m.args.last()) else {
                continue;
            };
            if m.args.len() < 2 || !has_execute_bit(&code[m.args[1].0..last.1]) {
                continue;
            }
            let path = spelled(text, *first);
            let program = writes.iter().any(|w| {
                let plain = w.args.get(1).is_some_and(|content| {
                    code[content.0..content.1].trim_ascii().is_empty()
                        && !text[content.0..content.1].contains("#!")
                });
                (item_of(m.at).unwrap_or(0)..m.at).contains(&w.at)
                    && w.args.first().is_some_and(|p| spelled(text, *p) == path)
                    && !plain
            });
            if program {
                found.push(Finding {
                    line: line(m.at),
                    function: function(m.at),
                    path,
                    rule: Rule::Mode,
                });
            }
        }
    }
    found.sort();
    found
}

/// Split the findings of `files` (relative path, findings) by `reviewed`: a finding is exempted
/// only by the marker rule at an entry's file, function and first argument, and each entry must
/// exempt exactly one. Returns the unexempted findings and the entries whose count is not one.
fn judged(files: &[(String, Vec<Finding>)], reviewed: &[Reviewed]) -> (Vec<String>, Vec<String>) {
    let mut counts = vec![0_usize; reviewed.len()];
    let mut unexempted = Vec::new();
    for (rel, found) in files {
        for f in found {
            let entry = reviewed.iter().position(|r| {
                *rel == r.file
                    && r.function == f.function
                    && r.path == f.path
                    && f.rule == Rule::Marker
            });
            match entry {
                Some(k) => counts[k] += 1,
                None => {
                    unexempted.push(format!("{rel}:{}: `{}` {}", f.line, f.path, f.rule.what()));
                }
            }
        }
    }
    let miscounted = reviewed
        .iter()
        .zip(counts)
        .filter(|(_, count)| *count != 1)
        .map(|(r, count)| {
            format!(
                "expected one reviewed staging write in {file} for {path}, found {count} ({why})",
                file = r.file,
                path = r.path,
                why = r.why
            )
        })
        .collect();
    (unexempted, miscounted)
}

/// The control: the shapes the member must see, and some it must not.
const SEEN: &str = r##"
fn stub(name: &str, script: &str) -> (Scratch, GitAcquireOptions) {
    let stub = dir.join("git");
    std::fs::write(&stub, format!("#!/bin/sh\n{script}")).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
}
fn rewritten() {
    fs::write(
        f.bin.join("podman"),
        format!("#!/bin/sh\nexit 125\n"),
    )
    .unwrap();
    let p = bin.join(name);
    fs::write(&p, FAKE).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    chmod(&stub, 0o755);
}
"##;

const NOT_SEEN: &str = r##"
// std::fs::write(&a, "#!/bin/sh\n"); std::fs::set_permissions(&a, from_mode(0o755));
fn made_program(path: &Path, body: &str) {
    let quote = '"';
    let text = "fs::write(&a, x); set_permissions(&a, from_mode(0o755))";
    let status = std::process::Command::new("sh")
        .args(["-c", "printf '#!/bin/sh\\n%s' \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh", body])
        .arg(path)
        .status()
        .unwrap();
}
fn diff_subjects(root: &Path) {
    std::fs::write(root.join("run.sh"), "echo hi\n").unwrap();
    std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&locked, x).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
}
fn written_here(q: &Path) {
    std::fs::write(&q, content).unwrap();
}
fn made_executable_elsewhere(q: &Path) {
    std::fs::create_dir(&q).unwrap();
    std::fs::set_permissions(&q, std::fs::Permissions::from_mode(0o755)).unwrap();
}
"##;

/// The reviewed staging write of `NOT_STARTED`, as a control text: alone it is exempted.
const STAGING: &str = r##"
fn tool(path: &Path, body: &str) {
    let staged = PathBuf::from(staged);
    std::fs::write(&staged, format!("#!/bin/sh\n{body}")).unwrap();
}
"##;

/// A second write named `staged`, in another function: an ordinary finding.
const STAGED_ELSEWHERE: &str = r##"
fn other(body: &str) {
    std::fs::write(&staged, format!("#!/bin/sh\n{body}")).unwrap();
}
"##;

/// A mode change on `staged` beside the reviewed write: an ordinary finding.
const STAGED_MODE: &str = r##"
fn tool(path: &Path, body: &str) {
    let staged = PathBuf::from(staged);
    std::fs::write(&staged, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
}
"##;

/// Check the positive and negative samples, then report unexempted source matches.
#[test]
fn stand_in_program_patterns_have_no_unreviewed_matches() {
    let seen: Vec<(usize, String, Rule)> = findings(SEEN)
        .into_iter()
        .map(|f| (f.line, f.path, f.rule))
        .collect();
    let want = [
        (4, "stub", Rule::Marker),
        (5, "stub", Rule::Mode),
        (8, "f.bin.join(\"podman\")", Rule::Marker),
        (15, "p", Rule::Mode),
    ];
    assert_eq!(
        seen,
        want.map(|(line, path, rule)| (line, path.to_owned(), rule)),
        "(control) the shapes the member must see"
    );
    let not_seen = findings(NOT_SEEN);
    assert!(
        not_seen.is_empty(),
        "(control) a comment, strings, a child-written program, files under review, a directory, \
         a write and a mode in two functions: {not_seen:?}"
    );
    let reviewed = NOT_STARTED[0].file.to_owned();
    let sample = |text: &str| vec![(reviewed.clone(), findings(text))];
    assert_eq!(
        judged(&sample(STAGING), &NOT_STARTED),
        (Vec::new(), Vec::new()),
        "(control) the reviewed staging write alone is exempted"
    );
    let (unexempted, miscounted) = judged(
        &sample(&format!("{STAGING}{STAGED_ELSEWHERE}")),
        &NOT_STARTED,
    );
    assert!(
        unexempted.len() == 1
            && unexempted[0].contains(":8: `staged` has #!/")
            && miscounted.is_empty(),
        "(control) a second write named `staged` in another function must be an unexempted \
         finding: {unexempted:?} {miscounted:?}"
    );
    let (unexempted, miscounted) = judged(&sample(STAGED_MODE), &NOT_STARTED);
    assert!(
        unexempted.len() == 1
            && unexempted[0].contains(":5: `staged` matches an earlier write")
            && miscounted.is_empty(),
        "(control) a mode change on `staged` beside the reviewed write must be an unexempted \
         finding: {unexempted:?} {miscounted:?}"
    );
    let root = workspace();
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files);
    rust_files(&root.join("fuzz"), &mut files);
    assert!(
        files.len() > 100,
        "(control) only {} Rust source paths collected",
        files.len()
    );
    let read: Vec<(String, Vec<Finding>)> = files
        .iter()
        .map(|file| {
            let rel = file
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let text = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{rel}: {e}"));
            let found = findings(&text);
            (rel, found)
        })
        .collect();
    let (unexempted, miscounted) = judged(&read, &NOT_STARTED);
    assert!(
        unexempted.is_empty(),
        "Review possible in-process program writes (ETXTBSY, KI-443). For stand-ins, use a child \
 writer such as `made_program` or `write_program`. If the file is never started, verify its \
 use before adding a reasoned `NOT_STARTED` entry for that single marker finding. Mode \
 findings require separate review.\n{}",
        unexempted.join("\n")
    );
    assert!(miscounted.is_empty(), "{}", miscounted.join("\n"));
}
