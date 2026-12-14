//! Lane HOOKS-ENV (register KI-366): the hooks' `deep-diff-forge/` above the sessions' state and
//! the scratch directory is checked to be writable by neither its group nor others once it is
//! there, so the hooks make it (and what is missing above it) with mode 0700, not by the umask:
//! under a umask of 002 it was made 0775, and every later hook would have refused it.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, the binary and temp directories"
)]

use deep_diff_forge_testkit::Scratch;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=ddf",
            "-c",
            "user.email=ddf@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// Two `agent check` runs under a umask of 002 with a home that has no state directory yet: the
/// first makes `deep-diff-forge/` with mode 0700 and the second is not refused; the judge runs at
/// both.
#[test]
fn the_hooks_state_directory_is_made_the_users_alone_whatever_the_umask() {
    let scratch = Scratch::new("hooks-scratch-umask");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let (root, home) = (base.join("repo"), base.join("home"));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&home).unwrap();
    git(&root, &["init", "-q"]);
    std::fs::write(root.join("warden.toml"), "# policy\n").unwrap();
    std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);
    std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    let ran = base.join("judge.ran");
    let judge = base.join("judge");
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '#!/bin/sh\\n[ \"$1\" = check ] && [ \"$2\" = --help ] && exit 0\\necho ran >> %s\\nexit 3\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"",
            "sh",
            judge.to_str().unwrap(),
            ran.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let check = || {
        let out = Command::new("sh")
            .args(["-c", "umask 002 && exec \"$@\"", "sh"])
            .arg(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .args(["agent", "check", "--judge", judge.to_str().unwrap()])
            .current_dir(&root)
            .env("HOME", &home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("XDG_STATE_HOME")
            .env_remove("CLAUDE_PROJECT_DIR")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    };
    let first = check();
    let own = home.join(".local/state/deep-diff-forge");
    let made_mode = std::fs::metadata(&own).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        made_mode, 0o700,
        "under a umask of 002 the hooks' state directory was made {made_mode:o}: {first}"
    );
    let second = check();
    let runs = std::fs::read_to_string(&ran)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(
        runs, 2,
        "the judge did not run at both checks under a umask of 002: {first}\n{second}"
    );
}
