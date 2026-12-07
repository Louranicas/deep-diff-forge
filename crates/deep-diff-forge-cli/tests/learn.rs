//! Anchor A-08: `deep-diff-forge learn` end to end, in an isolated `XDG_STATE_HOME`. Before, no
//! test ran the command, so replacing `learn_cmd` with a no-op survived mutation.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives the binary with an isolated environment"
)]

use deep_diff_forge_testkit::Scratch;
use std::io::Write as _;
use std::process::{Command, Stdio};

const RECEIPT: &str = r#"{"file_hash":"0123456789abcdef","language":"rust","parser_version":"v1","strategy":"syntax","fallback":null,"elapsed_ms":3,"bytes":10,"nodes":2,"cache":"cold","outcome":"accepted","revisited":false}"#;

fn learn(state: &std::path::Path, args: &[&str], stdin: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("learn")
        .args(args)
        .env("XDG_STATE_HOME", state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that refuses before reading may close stdin first.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn total(json: &str) -> u64 {
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(value["schema"], "deep-diff-forge.learning.v0");
    value["total_receipts"].as_u64().unwrap()
}

#[test]
fn learn_records_receipts_and_reports_them() {
    let scratch = Scratch::new("learn-e2e");
    let state = scratch.path().to_owned();

    let (code, out, err) = learn(&state, &["status", "--json"], "");
    assert_eq!(code, 0, "{err}");
    assert_eq!(total(&out), 0);

    let (code, _, err) = learn(&state, &["record", "--stdin"], RECEIPT);
    assert_eq!(code, 0, "{err}");
    let (code, out, _) = learn(&state, &["--json"], "");
    assert_eq!(code, 0);
    assert_eq!(total(&out), 1, "status is the default subcommand");

    // A path where the redacted id belongs is refused when read (C-07), and a self-contradicting
    // receipt or a path-shaped language is refused by the store (C-11); none is recorded, and each
    // is an invalid input (exit 4), never the retryable I/O exit 3.
    let path = RECEIPT.replace("0123456789abcdef", "src/secret.rs");
    let (code, _, err) = learn(&state, &["record", "--stdin"], &path);
    assert_eq!(code, 4, "{err}");
    let contradictory = RECEIPT.replace(r#""outcome":"accepted""#, r#""outcome":"revisited""#);
    let (code, _, err) = learn(&state, &["record", "--stdin"], &contradictory);
    assert_eq!(code, 4, "{err}");
    assert!(err.contains("contradicts"), "{err}");
    let language = RECEIPT.replace(r#""language":"rust""#, r#""language":"src/secret.rs""#);
    let (code, _, err) = learn(&state, &["record", "--stdin"], &language);
    assert_eq!(code, 4, "{err}");
    assert!(err.contains("invalid receipt: language"), "{err}");
    let (_, out, _) = learn(&state, &["status", "--json"], "");
    assert_eq!(total(&out), 1);

    let (code, out, err) = learn(&state, &["bogus"], "");
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    let (code, _, _) = learn(&state, &["record"], "");
    assert_eq!(code, 2, "record needs --stdin");
}

/// The store keeps every receipt and shows every hand edit: a record appended after a final
/// newline went missing is its own line (before, it was glued onto the last one and every later
/// `learn status` failed while `learn record` exited 0), and a line carrying a path in an extra
/// key is refused, naming its line (anchor A-05).
#[test]
fn learn_store_survives_a_lost_newline_and_refuses_extra_keys() {
    let scratch = Scratch::new("learn-torn");
    let state = scratch.path().to_owned();
    let store = state.join("deep-diff-forge/learning/receipts/strategy.jsonl");

    for _ in 0..2 {
        let (code, _, err) = learn(&state, &["record", "--stdin"], RECEIPT);
        assert_eq!(code, 0, "{err}");
    }
    let mut body = std::fs::read(&store).unwrap();
    assert_eq!(body.pop(), Some(b'\n'));
    std::fs::write(&store, &body).unwrap();
    let (code, _, err) = learn(&state, &["record", "--stdin"], RECEIPT);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = learn(&state, &["status", "--json"], "");
    assert_eq!(code, 0, "{err}");
    assert_eq!(total(&out), 3);

    let carrying = RECEIPT.replacen('{', r#"{"path":"secret/src/payments.rs","#, 1);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&store)
        .unwrap();
    writeln!(file, "{carrying}").unwrap();
    let (code, _, err) = learn(&state, &["status", "--json"], "");
    assert_eq!(code, 3, "{err}");
    assert!(
        err.contains("receipt store line 4: invalid receipt: a stored receipt holds a key"),
        "{err}"
    );
    assert!(!err.contains("secret"), "the key is not echoed: {err}");
}

/// A relative `XDG_STATE_HOME` is invalid (XDG Base Directory spec) and ignored: the store goes
/// under `$HOME/.local/state`, never under the working directory (often the repository under
/// review).
#[test]
fn a_relative_state_home_never_puts_the_store_under_the_working_directory() {
    let root = Scratch::new("learn-relative");
    let (cwd, home) = (root.join("checkout"), root.join("home"));
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["learn", "record", "--stdin"])
        .current_dir(&cwd)
        .env("XDG_STATE_HOME", "relstate")
        .env("HOME", &home)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(RECEIPT.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!cwd.join("relstate").exists(), "nothing under the cwd");
    assert!(
        home.join(".local/state/deep-diff-forge/learning/receipts/strategy.jsonl")
            .is_file()
    );
}

/// `doctor` names the state directory the store uses. Before, it formatted a relative
/// `XDG_STATE_HOME` as is (`state_dir=relstate/deep-diff-forge`), a place nothing writes to.
#[test]
fn doctor_reports_the_state_dir_the_store_uses() {
    let root = Scratch::new("doctor-state");
    let home = root.join("home");
    let doctor = |state_home: &std::ffi::OsStr| {
        let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .arg("doctor")
            .env("XDG_STATE_HOME", state_home)
            .env("HOME", &home)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let expected = format!(
        "state_dir={}\n",
        home.join(".local/state/deep-diff-forge").display()
    );
    assert!(doctor("relstate".as_ref()).contains(&expected));
    let absolute = root.join("state");
    assert!(doctor(absolute.as_os_str()).contains(&format!(
        "state_dir={}\n",
        absolute.join("deep-diff-forge").display()
    )));
    let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("doctor")
        .env("XDG_STATE_HOME", "relstate")
        .env("HOME", "relhome")
        .output()
        .unwrap();
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("state_dir=<unset: set XDG_STATE_HOME or HOME to an absolute path>\n")
    );
}

/// SECURITY.md (learning store): "Learning data is not uploaded by the project." The CLI's half
/// of the negative surface (the learning crate's own half is its unit test
/// `the_learning_crate_has_no_way_of_its_own_to_the_network`): the three `learn` functions of the
/// command line, the only CLI code that reads or writes the store, name no socket or HTTP client
/// and spawn no program. A fourth `learn_` function turns this red until it is read here too.
/// Not proven here: what the functions they call do outside the learning crate (output and the
/// argument reader), and that no other command reads the store (the TUI's learning panel does,
/// to show it). A command the user runs on the store is not an upload by the project.
#[test]
fn the_learn_commands_have_no_way_to_the_network() {
    let main = include_str!("../src/main.rs");
    assert_eq!(
        main.matches("\nfn learn_").count(),
        4,
        "the CLI's learn functions changed: read the new one here"
    );
    for name in [
        "learn_cmd",
        "learn_status",
        "learn_record",
        "learn_store_error",
    ] {
        let start = main
            .find(&format!("\nfn {name}("))
            .unwrap_or_else(|| panic!("no fn {name} in main.rs"));
        let body = &main[start..];
        let body = &body[..body.find("\n}\n").expect("the function's end")];
        for network in [
            "std::net",
            "TcpStream",
            "TcpListener",
            "UdpSocket",
            "UnixStream",
            "UnixListener",
            "UnixDatagram",
            "rustix::net",
            "Command",
            "reqwest",
            "ureq",
            "hyper",
            "http://",
            "https://",
        ] {
            assert!(!body.contains(network), "fn {name} names `{network}`");
        }
    }
}

/// The record budget of the store (`MAX_RECEIPTS`).
const BUDGET: usize = 100_000;

/// A store of `n` copies of [`RECEIPT`] under `state`, as a hand edit or an earlier build leaves
/// one (directories 0700, the file 0600). Returns the file's path and its bytes.
fn store_of(state: &std::path::Path, n: usize) -> (std::path::PathBuf, Vec<u8>) {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let dir = state.join("deep-diff-forge/learning/receipts");
    std::fs::create_dir_all(&dir).unwrap();
    for d in [state.join("deep-diff-forge/learning"), dir.clone()] {
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let file = dir.join("strategy.jsonl");
    let body = format!("{RECEIPT}\n").repeat(n).into_bytes();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .unwrap()
        .write_all(&body)
        .unwrap();
    (file, body)
}

/// What every `learn` command tells a user whose store cannot be read for a budget.
const TO_READ: &str = "Deep-Diff-Forge never trims it: remove complete receipts until the store \
                       is within its budgets (100000 receipts, 64 MiB), or move the file aside to \
                       start an empty store.\n";

/// What a user is told whose store is over its size budget (review 2 of lane LEARN, row 3:
/// blank lines take room too, so removing complete receipts alone may not free it).
const TO_FREE_READ: &str = "Deep-Diff-Forge never trims it: remove lines from it (complete \
                            receipts, or blank lines) until it is within 64 MiB, or move the file \
                            aside to start an empty store.\n";

/// What `learn record` tells a user whose store has no room for this record.
const TO_FREE_WRITE: &str = "Deep-Diff-Forge never trims it: to record more, the store needs room \
                             for the record; remove lines from it (complete receipts, or blank \
                             lines), or move the file aside to start an empty store.\n";

/// What `learn record` tells a user whose store holds its record budget.
const TO_WRITE: &str = "Deep-Diff-Forge never trims it: to record more, the store needs fewer \
                        than 100000 receipts and room for the record; remove complete receipts \
                        from it, or move the file aside to start an empty store.\n";

/// Register KI-279: `learn record` on a store at its record budget is refused (exit 3) with a
/// sentence that names the store's file, the budget and what its user can do, and writes
/// nothing; the store stays readable. 0.11.1 wrote record 100,001, said "recorded", and from
/// then on `learn status` failed for the whole store.
#[test]
fn learn_record_at_the_record_budget_is_refused_by_name_and_writes_nothing() {
    let scratch = Scratch::new("learn-full");
    let state = scratch.path().to_owned();
    let (file, before) = store_of(&state, BUDGET);
    let (code, out, err) = learn(&state, &["record", "--stdin"], RECEIPT);
    assert_eq!((code, out.as_str()), (3, ""), "{err}");
    assert!(
        err.starts_with("error: could not record receipt: the learning store \""),
        "{err}"
    );
    assert!(
        err.ends_with(&format!(
            "strategy.jsonl\" holds {BUDGET} receipts, its record budget: one more would make it \
             unreadable; nothing was recorded. {TO_WRITE}"
        )),
        "{err}"
    );
    assert_eq!(std::fs::read(&file).unwrap(), before, "the store changed");
    let (code, out, err) = learn(&state, &["status", "--json"], "");
    assert_eq!(code, 0, "{err}");
    assert_eq!(total(&out), BUDGET as u64);
}

/// A store already over the budget (written by 0.11.1) is named, with what its user can do, by
/// `learn status` and by `learn record`, which appends nothing to it. What the sentence offers
/// is true: the file moved aside, `learn record` starts an empty store; lines deleted by hand,
/// the store is read again.
#[test]
fn a_store_over_the_record_budget_names_its_file_and_what_to_do() {
    let scratch = Scratch::new("learn-over");
    let state = scratch.path().to_owned();
    let (file, before) = store_of(&state, BUDGET + 1);
    let said = format!(
        "strategy.jsonl\" holds more than {BUDGET} receipts, its record budget, and cannot be read \
         (0.11.1 and earlier could write past the budget){{}}. {TO_READ}"
    );
    let (code, _, err) = learn(&state, &["status"], "");
    assert_eq!(code, 3, "{err}");
    assert!(
        err.starts_with("error: could not read learning store: the learning store \""),
        "{err}"
    );
    assert!(err.ends_with(&said.replace("{}", "")), "{err}");
    let (code, _, err) = learn(&state, &["record", "--stdin"], RECEIPT);
    assert_eq!(code, 3, "{err}");
    assert!(
        err.ends_with(&said.replace("{}", "; nothing was recorded")),
        "{err}"
    );
    assert_eq!(std::fs::read(&file).unwrap(), before, "the store changed");

    let aside = file.with_extension("jsonl.aside");
    std::fs::rename(&file, &aside).unwrap();
    let (code, _, err) = learn(&state, &["record", "--stdin"], RECEIPT);
    assert_eq!(code, 0, "{err}");
    let (_, out, _) = learn(&state, &["status", "--json"], "");
    assert_eq!(total(&out), 1);
    std::fs::remove_file(&file).unwrap();
    std::fs::rename(&aside, &file).unwrap();
    let kept = before.len() - RECEIPT.len() - 1;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .unwrap()
        .set_len(kept as u64)
        .unwrap();
    let (code, out, err) = learn(&state, &["status", "--json"], "");
    assert_eq!(code, 0, "{err}");
    assert_eq!(total(&out), BUDGET as u64);
}

/// Review 1 of lane LEARN, row 2 (the Claude reviewer's probe): this test holds the store's lock,
/// `learn record` waits for it, a copy is renamed over the store (an editor's save) and the lock
/// is let go. The writer refuses (exit 3) and writes to neither file; 0.11.1 and round 1 said
/// "recorded" for a record that went into the unlinked file.
#[test]
fn learn_record_refuses_a_store_replaced_while_it_waits() {
    use nix::fcntl::{Flock, FlockArg};
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let scratch = Scratch::new("learn-replaced");
    let state = scratch.path().to_owned();
    let (file, before) = store_of(&state, 1);
    let held = Flock::lock(std::fs::File::open(&file).unwrap(), FlockArg::LockExclusive).unwrap();
    let mut replaced = std::fs::File::open(&file).unwrap();
    let copy = file.with_extension("jsonl.saved");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&copy)
        .unwrap()
        .write_all(&before)
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args(["learn", "record", "--stdin"])
        .env("XDG_STATE_HOME", &state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(RECEIPT.as_bytes())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    std::fs::rename(&copy, &file).unwrap();
    drop(held);
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        (out.status.code(), out.stdout.as_slice()),
        (Some(3), &b""[..]),
        "{err}"
    );
    assert!(
        err.ends_with(
            "strategy.jsonl\" was replaced or moved while this write waited for its lock; nothing \
             was recorded. Run the command again to record into the store that is there now.\n"
        ),
        "{err}"
    );
    assert_eq!(std::fs::read(&file).unwrap(), before, "the store changed");
    let mut old = Vec::new();
    replaced.read_to_end(&mut old).unwrap();
    assert_eq!(
        old, before,
        "a record went into the replaced (unlinked) file"
    );
}

/// A store of `records` copies of [`RECEIPT`] padded with lines of spaces to `size` bytes.
fn store_at(state: &std::path::Path, records: usize, size: usize) -> (std::path::PathBuf, Vec<u8>) {
    let (file, mut body) = store_of(state, records);
    while body.len() < size {
        let line = (size - body.len()).min(1024);
        body.extend(std::iter::repeat_n(b' ', line - 1));
        body.push(b'\n');
    }
    std::fs::write(&file, &body).unwrap();
    (file, body)
}

/// Review 1 of lane LEARN, row 3 (Astra's fixtures): every budget refusal names the file, the
/// cause and what to do, and `learn status` and `learn record` name the same first cause. Over the
/// size budget by a byte: "larger than its 64 MiB size budget", on `status`, `status --json` and
/// `record`. Exactly at the size budget with 100,001 records: the record budget on both (round 1's
/// `record` said the size). With 100,000: `status` reads it and `record` is refused by the record
/// budget. Ten bytes free: the bytes left and the bytes needed. No refusal changes the store.
#[test]
fn every_budget_refusal_names_the_file_the_cause_and_the_remedy() {
    const MIB64: usize = 64 * 1024 * 1024;
    let larger = "strategy.jsonl\" is larger than its 64 MiB size budget and cannot be read (two \
                  writers of 0.11.1 or earlier at once could write past it)";
    let over = format!(
        "strategy.jsonl\" holds more than {BUDGET} receipts, its record budget, and cannot be read \
         (0.11.1 and earlier could write past the budget)"
    );
    let line = RECEIPT.len() + 1;
    let cases: [(usize, usize, Option<String>, String); 4] = [
        (
            0,
            MIB64 + 1,
            Some(format!("{larger}. {TO_FREE_READ}")),
            format!("{larger}; nothing was recorded. {TO_FREE_READ}"),
        ),
        (
            BUDGET + 1,
            MIB64,
            Some(format!("{over}. {TO_READ}")),
            format!("{over}; nothing was recorded. {TO_READ}"),
        ),
        (
            BUDGET,
            MIB64,
            None,
            format!(
                "strategy.jsonl\" holds {BUDGET} receipts, its record budget: one more would make it \
                 unreadable; nothing was recorded. {TO_WRITE}"
            ),
        ),
        (
            1,
            MIB64 - 10,
            None,
            format!(
                "strategy.jsonl\" has 10 bytes left of its 64 MiB size budget and this receipt needs \
                 {line}; nothing was recorded. {TO_FREE_WRITE}"
            ),
        ),
    ];
    for (records, size, read, write) in cases {
        let scratch = Scratch::new("learn-budgets");
        let state = scratch.path().to_owned();
        let (file, before) = store_at(&state, records, size);
        for args in [&["status"][..], &["status", "--json"][..]] {
            let (code, out, err) = learn(&state, args, "");
            match &read {
                Some(said) => {
                    assert_eq!((code, out.as_str()), (3, ""), "{err}");
                    assert!(
                        err.starts_with(
                            "error: could not read learning store: the learning store \""
                        ),
                        "{err}"
                    );
                    assert!(err.ends_with(said.as_str()), "{args:?} {err}");
                }
                None => assert_eq!(code, 0, "{err}"),
            }
        }
        let (code, out, err) = learn(&state, &["record", "--stdin"], RECEIPT);
        assert_eq!((code, out.as_str()), (3, ""), "{err}");
        assert!(
            err.starts_with("error: could not record receipt: the learning store \""),
            "{err}"
        );
        assert!(err.ends_with(write.as_str()), "{err}");
        assert!(std::fs::read(&file).unwrap() == before, "the store changed");
    }
}

/// Review 2 of lane LEARN, row 2 (Astra's fixture): a store holding a line one byte over the
/// per-record budget (1,048,576 spaces and a newline) is named with the file, the cause and what
/// to do on `status`, `status --json` and `record`, apart from a last line at the budget
/// without its newline (`an_unterminated_last_line_…`); round 2 said only "io error: receipt
/// record exceeds the per-record budget". The store is left as it was.
#[test]
fn a_store_holding_a_line_over_the_budget_names_it() {
    let scratch = Scratch::new("learn-line-over");
    let state = scratch.path().to_owned();
    let (file, _) = store_of(&state, 1);
    let mut body = std::fs::read(&file).unwrap();
    body.extend(std::iter::repeat_n(b' ', 1024 * 1024));
    body.push(b'\n');
    std::fs::write(&file, &body).unwrap();
    let said = "strategy.jsonl\" holds a line longer than the 1 MiB per-record budget and cannot \
                be read{}. Deep-Diff-Forge never trims it: remove that line yourself, or move the \
                file aside to start an empty store.\n";
    for args in [&["status"][..], &["status", "--json"][..]] {
        let (code, out, err) = learn(&state, args, "");
        assert_eq!((code, out.as_str()), (3, ""), "{err}");
        assert!(
            err.starts_with("error: could not read learning store: the learning store \""),
            "{err}"
        );
        assert!(err.ends_with(&said.replace("{}", "")), "{args:?} {err}");
    }
    let (code, out, err) = learn(&state, &["record", "--stdin"], RECEIPT);
    assert_eq!((code, out.as_str()), (3, ""), "{err}");
    assert!(
        err.ends_with(&said.replace("{}", "; nothing was recorded")),
        "{err}"
    );
    assert!(std::fs::read(&file).unwrap() == body, "the store changed");
}

/// Review 2 of lane LEARN, row 1 (Astra's cases, measured on 0.11.1 and round 2): `learn record`
/// under a file-size limit that admits 0, 20, 199 and 200 bytes of its 200-byte record, with
/// SIGXFSZ ignored so that the write's error returns (`prlimit` of util-linux, Linux only). Before,
/// 20 bytes left the store unreadable and 199 left a record without its newline that a retry
/// duplicated. Now the first three exit 3, say the store was restored, and leave it byte for byte
/// as it was and readable; 200 records; a retry after the 199 case records once.
#[cfg(target_os = "linux")]
#[test]
fn a_write_cut_short_leaves_the_store_as_it_was() {
    let line = RECEIPT.len() + 1;
    for admitted in [0, 20, line - 1, line] {
        let scratch = Scratch::new("learn-cut-write");
        let state = scratch.path().to_owned();
        let (file, before) = store_of(&state, 1);
        let limit = before.len() + admitted;
        let out = Command::new("sh")
            .args([
                "-c",
                "trap '' XFSZ; exec prlimit --fsize=$1:$1 -- \"$2\" learn record --stdin",
                "sh",
                &limit.to_string(),
                env!("CARGO_BIN_EXE_deep-diff-forge"),
            ])
            .env("XDG_STATE_HOME", &state)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                child.stdin.take().unwrap().write_all(RECEIPT.as_bytes())?;
                child.wait_with_output()
            })
            .unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        let (code, status, err) = (
            out.status.code(),
            learn(&state, &["status", "--json"], ""),
            err,
        );
        if admitted == line {
            assert_eq!(code, Some(0), "{err}");
            assert_eq!(total(&status.1), 2);
            continue;
        }
        assert_eq!(code, Some(3), "{admitted} bytes admitted: {err}");
        assert!(
            err.starts_with("error: could not record receipt: the learning store \""),
            "{err}"
        );
        assert!(
            err.contains("\" could not take this receipt: the write failed ("),
            "{err}"
        );
        assert!(
            err.ends_with(") and the store was restored: nothing was recorded.\n"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(&file).unwrap(),
            before,
            "{admitted} bytes of the record stayed in the store"
        );
        assert_eq!((status.0, total(&status.1)), (0, 1), "{}", status.2);
        let (code, _, err) = learn(&state, &["record", "--stdin"], RECEIPT);
        assert_eq!(code, 0, "the retry: {err}");
        let (_, out, _) = learn(&state, &["status", "--json"], "");
        assert_eq!(total(&out), 2, "the retry recorded once");
    }
}

/// Every character of `text` a terminal would act on is shown as an escape: no control
/// character but the line feed that ends it, no bidi override, one line.
fn assert_terminal_safe(text: &str) {
    let body = text.strip_suffix('\n').unwrap_or(text);
    assert!(
        !body.chars().any(|c| c.is_control() && c != '\t'),
        "a raw control character reached the terminal: {text:?}"
    );
    assert!(!body.contains('\u{202e}'), "a raw bidi override: {text:?}");
}

/// The hostile text of KI-280: a window-title escape, a bell, a screen clear, a carriage return
/// that would let a forged line overwrite the real one, and a bidi override.
const HOSTILE: &str = "\u{1b}]0;pwned\u{7}\u{1b}[2J\rrecorded: forged\u{202e}evil";

/// Register KI-280: the parser's words for a refused receipt quote the input; they reach the
/// terminal through `display_safe_bounded_ends`: every control and bidi character as an escape, up
/// to 1,024 rendered bytes of the quoted error text (its first and last 512, about), the cut
/// between whole escapes and the bytes left out counted between them, so the parser's end ("expected
/// …, at line 1 column N") is kept (review 1 of lane LEARN, row 4). Exit 4 and the sentence's
/// fixed start unchanged. (0.11.1 printed the input raw and whole.)
#[test]
fn a_refused_receipt_reaches_the_terminal_safe_and_cut_between_whole_escapes() {
    let scratch = Scratch::new("learn-echo");
    let state = scratch.path().to_owned();
    let hostile = RECEIPT.replace(
        r#""strategy":"syntax""#,
        &format!(
            r#""strategy":{}"#,
            serde_json::json!(format!("{HOSTILE}{}", "x".repeat(3000)))
        ),
    );
    let (code, out, err) = learn(&state, &["record", "--stdin"], &hostile);
    assert_eq!((code, out.as_str()), (4, ""), "{err}");
    assert_terminal_safe(&err);
    assert!(
        err.starts_with(
            r"error: invalid receipt: deserialize error: unknown variant `\x1b]0;pwned\x07\x1b[2J\x0drecorded: forged\u{202e}evilxxx"
        ),
        "{err}"
    );
    assert!(err.contains(" bytes omitted] ...xxx"), "{err}");
    assert!(
        err.contains("xxx`, expected one of `patch`, `syntax`, `hybrid` at line 1 column "),
        "the parser's end was not kept: {err}"
    );
    assert!(
        rendered(err.trim_start_matches("error: invalid receipt: ")) <= 1024,
        "{err}"
    );

    // An escape that would straddle the end of the kept start (512 bytes) is left out whole,
    // never parted: the 36 bytes of "deserialize error: unknown variant `", 474 of `x`, then ESC
    // (4 bytes shown).
    let straddle = RECEIPT.replace(
        r#""strategy":"syntax""#,
        &format!(
            r#""strategy":{}"#,
            serde_json::json!(format!("{}\u{1b}{}", "x".repeat(474), "y".repeat(2000)))
        ),
    );
    let (code, _, err) = learn(&state, &["record", "--stdin"], &straddle);
    assert_eq!(code, 4, "{err}");
    let head = format!(
        "error: invalid receipt: deserialize error: unknown variant `{}... [",
        "x".repeat(474)
    );
    assert!(
        err.starts_with(&head),
        "an escape was parted or the cut moved: {err:?}"
    );

    // A string where a number goes: the parser quotes it too.
    let typed = RECEIPT.replace(
        r#""elapsed_ms":3"#,
        &format!(
            r#""elapsed_ms":{}"#,
            serde_json::json!(format!("{HOSTILE}{}", "x".repeat(3000)))
        ),
    );
    let (code, _, err) = learn(&state, &["record", "--stdin"], &typed);
    assert_eq!(code, 4, "{err}");
    assert_terminal_safe(&err);
    assert!(err.contains(" bytes omitted] ..."), "{err}");
    assert!(err.contains(", expected u64 at line 1 column "), "{err}");
    let (_, out, _) = learn(&state, &["status", "--json"], "");
    assert_eq!(total(&out), 0, "a refused receipt was written");
}

/// Text from the store's own file (a line a user or another program wrote) is quoted by the
/// reader's error; `learn status` shows it safe and cut as `learn record` shows its input, the
/// line number and exit 3 unchanged. (0.11.1 printed the stored text raw and whole.)
#[test]
fn a_stored_line_reaches_the_terminal_safe_and_cut() {
    let scratch = Scratch::new("learn-stored-echo");
    let state = scratch.path().to_owned();
    let (file, _) = store_of(&state, 1);
    let line = RECEIPT.replace(
        r#""strategy":"syntax""#,
        &format!(
            r#""strategy":{}"#,
            serde_json::json!(format!("{HOSTILE}{}", "x".repeat(3000)))
        ),
    );
    std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(format!("{line}\n").as_bytes())
        .unwrap();
    for args in [&["status"][..], &["status", "--json"][..]] {
        let (code, out, err) = learn(&state, args, "");
        assert_eq!((code, out.as_str()), (3, ""), "{err}");
        assert_terminal_safe(&err);
        assert!(
            err.starts_with(
                r"error: could not read learning store: io error: receipt store line 2: deserialize error: unknown variant `\x1b]0;pwned\x07"
            ),
            "{err}"
        );
        assert!(err.contains(" bytes omitted] ...xxx"), "{err}");
        assert!(
            err.contains("xxx`, expected one of `patch`, `syntax`, `hybrid` at line 1 column "),
            "the parser's end was not kept: {err}"
        );
        assert!(
            rendered(err.trim_start_matches("error: could not read learning store: ")) <= 1024,
            "{err}"
        );
    }
}

/// The rendered bytes of the quoted error text in `shown` (one line): without the count of
/// bytes left out and the line's end.
fn rendered(shown: &str) -> usize {
    let shown = shown.strip_suffix('\n').unwrap_or(shown);
    match (shown.find("... ["), shown.find(" bytes omitted] ...")) {
        (Some(from), Some(to)) => shown.len() - (to + " bytes omitted] ...".len() - from),
        _ => shown.len(),
    }
}

/// The store's place comes from `XDG_STATE_HOME`: `learn status` shows it through
/// `display_safe`, the budget's sentence as a shown path, and `--json` keeps it exact (escaped
/// once, by the JSON form: its value read back is the directory itself).
#[test]
fn the_store_s_place_is_shown_safe_and_kept_exact_in_json() {
    let scratch = Scratch::new("learn-place");
    let state = scratch.path().join("st\u{1b}[2Jate\u{202e}");
    std::fs::create_dir_all(&state).unwrap();
    let (code, out, err) = learn(&state, &["status"], "");
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains(r"st\x1b[2Jate\u{202e}/deep-diff-forge/learning"),
        "{out}"
    );
    for line in out.lines() {
        assert_terminal_safe(line);
    }
    let (code, out, err) = learn(&state, &["status", "--json"], "");
    assert_eq!(code, 0, "{err}");
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        value["store"].as_str().unwrap(),
        state.join("deep-diff-forge/learning").to_str().unwrap()
    );
    store_of(&state, BUDGET);
    let (code, _, err) = learn(&state, &["record", "--stdin"], RECEIPT);
    assert_eq!(code, 3, "{err}");
    assert_terminal_safe(&err);
    // (the place is a shown path: under a long temporary directory its middle is cut, so only
    // its end is certain to be shown)
    assert!(
        err.contains("strategy.jsonl\" holds 100000 receipts, its record budget"),
        "{err}"
    );
}
