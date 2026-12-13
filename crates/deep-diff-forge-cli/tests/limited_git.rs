//! Lane PIDX, L1 (ruling 5 on row 1; Vesper's answer 3, "a trusted re-exec limiter"): the
//! product's own executable in its internal limited-Git role
//! (`deep_diff_forge_core::git::LIMITED_GIT_ROLE`) runs a program with a per-file write limit of
//! `PRIVATE_FILE_MOST` (1 GiB), soft and hard. Members: the role refuses what the product does not
//! give it, with its fixed line and its own exit status; a write that reaches the limit ends the
//! process with `SIGXFSZ`, for every regular file it writes, while a write that stays under it is
//! made; a pipe carries more than the limit unchanged; an argument that only resembles the role's
//! name reaches the ordinary command line. The writes past the limit are sparse (`dd` seeks to the
//! limit and writes one byte), so no gigabyte is written. Plant: the role without its `setrlimit`:
//! the write past the limit is made, red on "a write at the limit through the role was not
//! stopped".
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: runs the binary in its internal role and the programs it executes"
)]

use deep_diff_forge_core::git::{
    LIMITED_GIT_FAILED, LIMITED_GIT_FAILED_WORDS, LIMITED_GIT_ROLE, PRIVATE_FILE_MOST,
};
use deep_diff_forge_testkit::Scratch;
use std::os::unix::process::ExitStatusExt as _;
use std::process::{Command, Output, Stdio};

/// `SIGXFSZ`: 25 on Linux and on macOS (`<signal.h>` of each).
const SIGXFSZ: i32 = 25;

/// The binary in its role with these arguments after the role's name.
fn role(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg(LIMITED_GIT_ROLE)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// The absolute path of `program` on this system's `PATH`.
fn which(program: &str) -> String {
    let out = Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .output()
        .unwrap();
    let path = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    assert!(path.starts_with('/'), "{program} not found on PATH");
    path
}

/// `dd` writing one byte at offset `seek` of the file `of`, its own words silenced.
fn one_byte_at(of: &std::path::Path, seek: u64) -> Vec<String> {
    vec![
        "if=/dev/zero".to_owned(),
        format!("of={}", of.display()),
        "bs=1".to_owned(),
        "count=1".to_owned(),
        format!("seek={seek}"),
    ]
}

#[test]
fn the_role_refuses_what_the_product_does_not_give_it() {
    let mut got = Vec::new();
    for (case, args) in [
        ("no program", vec![]),
        ("a relative program", vec!["git", "--version"]),
        ("an empty program", vec![""]),
        ("the role's name again", vec![LIMITED_GIT_ROLE, "/bin/sh"]),
        (
            "a program that does not exist",
            vec!["/nonexistent/ddf-l1/git"],
        ),
    ] {
        let out = role(&args);
        let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if out.status.code() != Some(LIMITED_GIT_FAILED) || said != LIMITED_GIT_FAILED_WORDS {
            got.push(format!("{case}: status {:?}, said {said:?}", out.status));
        }
    }
    assert!(got.is_empty(), "{}", got.join("\n"));
}

#[test]
fn a_write_at_the_limit_through_the_role_ends_with_sigxfsz_for_every_file() {
    let dir = Scratch::new("ddf-l1-fsize");
    let dd = which("dd");
    let mut got = Vec::new();
    // (control) one byte that ends just under the limit is written
    let under = dir.join("under");
    let args = one_byte_at(&under, PRIVATE_FILE_MOST - 1);
    let mut list: Vec<&str> = vec![&dd];
    list.extend(args.iter().map(String::as_str));
    let out = role(&list);
    let size = std::fs::metadata(&under).map(|found| found.len());
    if !out.status.success() || size.as_ref().ok() != Some(&PRIVATE_FILE_MOST) {
        got.push(format!(
            "(control) a byte under the limit: status {:?}, size {size:?}",
            out.status
        ));
    }
    // a byte at the limit, in two different files: each ends the process with SIGXFSZ
    for name in ["at-the-limit", "another-file"] {
        let at = dir.join(name);
        let args = one_byte_at(&at, PRIVATE_FILE_MOST);
        let mut list: Vec<&str> = vec![&dd];
        list.extend(args.iter().map(String::as_str));
        let out = role(&list);
        let size = std::fs::metadata(&at).map_or(0, |found| found.len());
        if out.status.signal() != Some(SIGXFSZ) || size > PRIVATE_FILE_MOST {
            got.push(format!(
                "{name}: a write at the limit through the role was not stopped (status {:?}, size {size})",
                out.status
            ));
        }
    }
    // (control) the same write without the role is made: the limit is the role's
    let direct = dir.join("direct");
    let out = Command::new(&dd)
        .args(one_byte_at(&direct, PRIVATE_FILE_MOST))
        .stderr(Stdio::null())
        .status()
        .unwrap();
    let size = std::fs::metadata(&direct).map_or(0, |found| found.len());
    if !out.success() || size != PRIVATE_FILE_MOST + 1 {
        got.push(format!(
            "(control) the same write without the role: status {out:?}, size {size}"
        ));
    }
    assert!(got.is_empty(), "{}", got.join("\n"));
}

#[test]
fn a_pipe_through_the_role_carries_more_than_the_limit() {
    let dd = which("dd");
    let mib: u64 = 1 << 20;
    let blocks = PRIVATE_FILE_MOST / mib + 1;
    let mut child = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .args([
            LIMITED_GIT_ROLE,
            &dd,
            "if=/dev/zero",
            "bs=1048576",
            &format!("count={blocks}"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let carried = std::io::copy(&mut child.stdout.take().unwrap(), &mut std::io::sink()).unwrap();
    let status = child.wait().unwrap();
    assert!(
        status.success() && carried == blocks * mib,
        "a pipe through the role: status {status:?}, {carried} bytes of {}",
        blocks * mib
    );
}

#[test]
fn an_argument_that_only_resembles_the_role_reaches_the_command_line() {
    let mut got = Vec::new();
    for args in [
        vec!["__ddf-limited-gitx", "/bin/sh"],
        vec!["--__ddf-limited-git", "/bin/sh"],
        vec!["review", LIMITED_GIT_ROLE, "/bin/sh"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        if out.status.code() == Some(LIMITED_GIT_FAILED) || said.contains(LIMITED_GIT_FAILED_WORDS)
        {
            got.push(format!("{args:?} was taken for the role: {said}"));
        }
        if out.status.success() {
            got.push(format!("{args:?} succeeded ({said}): it ran something"));
        }
    }
    let help = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
        .arg("--help")
        .output()
        .unwrap();
    if String::from_utf8_lossy(&help.stdout).contains(LIMITED_GIT_ROLE) {
        got.push("the help names the internal role".to_owned());
    }
    assert!(got.is_empty(), "{}", got.join("\n"));
}
