//! Lane TESTS-3 (register KI-443): no test of this workspace writes a program in its own process.
//!
//! A test that writes a file and then starts it, or hands it to code that starts it, can see the
//! start fail with "Text file busy" (ETXTBSY, os error 26): while the file is open for writing in
//! the test process, another test thread may fork, and that child holds a copy of the writable
//! descriptor until its own `exec`. Lane GATE-3's gate saw it once, in the patch crate's
//! `each_way_out_of_the_streamed_listing`. The tests write every program through a child process
//! (`sh -c 'printf … > "$2" && chmod 755 "$2"'`, or `cat >` from a pipe, as `made_program` and
//! `write_program` do), so no descriptor open for writing exists in the test process.
//!
//! The member below reads the Rust source text of `crates/` and `fuzz/`. It is a tripwire, not a
//! proof. It sees two shapes, in code only (comments, strings and character literals are blanked
//! first): (1) a call of `fs::write` whose arguments hold an interpreter line (`#!/`); (2) a call
//! of `set_permissions` or `chmod` with an octal literal that has an execute bit, whose first
//! argument is spelled as the first argument of an `fs::write` or `File::create` earlier in the
//! same `fn` item, unless that write's content is one plain literal without `#!` (a file under
//! review, such as an executable `run.sh` holding `echo hi`, not a program). It does not see: a
//! program written through a helper in one function and made executable in another; a mode from
//! a variable; `fs::copy` of a program (the copy keeps the mode); a write over an existing program
//! whose text has no `#!` in the call itself; the same path under two spellings; `OpenOptions`
//! with a mode. A green run says only that none of the shapes it knows was found.

use std::path::{Path, PathBuf};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Writes that hold an interpreter line and are not programs: (file, first argument, why).
/// An entry that no longer matches anything fails the member.
const NOT_STARTED: [(&str, &str, &str); 1] = [(
    "crates/deep-diff-forge-cli/tests/repo_scripts.rs",
    "staged",
    "a staging file: `install`, a child process, makes the program from it (lane TESTS-2, row 6)",
)];

/// Every `.rs` file under `dir`, in name order; links, `target` and hidden directories are skipped.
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

/// Where the literal or comment that starts at `i` ends (exclusive), or `None` if none starts.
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

/// `text` with every comment and every string, byte string, raw string and character literal
/// replaced by spaces (line ends kept), so a call is found only in code and the offsets agree.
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

/// A call found in code: where its name starts and its arguments' byte ranges.
struct Call {
    at: usize,
    args: Vec<(usize, usize)>,
}

/// Every call of `name` (ending in `(`) in `code` that is not part of a longer name or a `fn` item.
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

/// The argument's text with spaces removed and a leading `&` dropped.
fn spelled(text: &str, (from, to): (usize, usize)) -> String {
    let joined: String = text[from..to].split_whitespace().collect();
    joined.trim_start_matches('&').to_owned()
}

/// Whether `code` holds an octal literal (`0o…`) with an execute bit.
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

/// What the member finds in one file's `text`: (line, first argument, what).
fn findings(text: &str) -> Vec<(usize, String, &'static str)> {
    let code = code_of(text);
    let line = |at: usize| 1 + text[..at].matches('\n').count();
    let items: Vec<usize> = calls(&code, "fn ").iter().map(|c| c.at).collect();
    let item_of = |at: usize| items.iter().copied().filter(|i| *i < at).max().unwrap_or(0);
    let mut writes = calls(&code, "fs::write(");
    writes.extend(calls(&code, "File::create("));
    let mut found = Vec::new();
    for w in &writes {
        if let (Some(first), Some(last)) = (w.args.first(), w.args.last())
            && text[first.0..last.1].contains("#!/")
        {
            let what = "is written with an interpreter line in the test's own process";
            found.push((line(w.at), spelled(text, *first), what));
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
                (item_of(m.at)..m.at).contains(&w.at)
                    && w.args.first().is_some_and(|p| spelled(text, *p) == path)
                    && !plain
            });
            if program {
                let what = "is written and made executable in the test's own process";
                found.push((line(m.at), path, what));
            }
        }
    }
    found.sort();
    found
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

/// KI-443's member: no file of `crates/` or `fuzz/` holds a shape of a program written in the
/// test's own process (the module comment says what it sees and what it does not).
#[test]
fn no_test_writes_a_program_in_its_own_process() {
    let seen: Vec<(usize, String)> = findings(SEEN)
        .into_iter()
        .map(|(line, path, _)| (line, path))
        .collect();
    let want = [
        (4, "stub"),
        (5, "stub"),
        (8, "f.bin.join(\"podman\")"),
        (15, "p"),
    ];
    assert_eq!(
        seen,
        want.map(|(line, path)| (line, path.to_owned())),
        "(control) the shapes the member must see"
    );
    let not_seen = findings(NOT_SEEN);
    assert!(
        not_seen.is_empty(),
        "(control) a comment, strings, a child-written program, files under review, a directory, \
         a write and a mode in two functions: {not_seen:?}"
    );
    let root = workspace();
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files);
    rust_files(&root.join("fuzz"), &mut files);
    assert!(
        files.len() > 100,
        "(control) only {} sources read",
        files.len()
    );
    let mut used = [false; NOT_STARTED.len()];
    let mut found = Vec::new();
    for file in &files {
        let rel = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let text = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{rel}: {e}"));
        for (line, path, what) in findings(&text) {
            match NOT_STARTED
                .iter()
                .position(|(f, p, _)| *f == rel && *p == path)
            {
                Some(k) => used[k] = true,
                None => found.push(format!("{rel}:{line}: `{path}` {what}")),
            }
        }
    }
    assert!(
        found.is_empty(),
        "a test writes a program in its own process; write it through a child process, as \
         `made_program` and `write_program` do (ETXTBSY, KI-443):\n{}",
        found.join("\n")
    );
    for ((file, path, why), used) in NOT_STARTED.iter().zip(used) {
        assert!(
            used,
            "an entry of NOT_STARTED matches nothing: {file} `{path}` ({why})"
        );
    }
}
