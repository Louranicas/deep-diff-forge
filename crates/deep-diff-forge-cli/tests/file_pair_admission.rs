//! Lane CFGHOOK of 0.11.2, Vesper's answer 4, item 2, choice (i): the direct comparison of two
//! files starts `git diff --no-index`, so it waits for the same admission of the Git version as
//! every other Git the product starts, and it takes the same start-up option, placed first:
//! `deep-diff-forge --allow-unaudited-git-minor MAJOR.MINOR [--] OLD NEW [options]`. The option
//! admits exactly one newer minor and changes no other control.
//!
//! A stand-in `git` first on `PATH` answers `git version` with the line in its file `line`, keeps
//! every other call's arguments and `GIT_CONFIG_PARAMETERS`, and runs the real Git.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives git, the binary and temp directories"
)]

use deep_diff_forge_testkit::Scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const OPTION: &str = "--allow-unaudited-git-minor";

/// Write the program `body` at `path` through a child process (ETXTBSY).
fn program(path: &Path, body: &str) {
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
            body,
            path.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
}

/// Two files to compare, a file named like the option, a home, the stand-in `git` and a canary.
struct Pair {
    dir: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    calls: PathBuf,
    canary: PathBuf,
    log: PathBuf,
    real: String,
    real_path: String,
    _scratch: Scratch,
}

impl Pair {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(&format!("file-pair-admission-{name}"));
        let base = std::fs::canonicalize(scratch.path()).unwrap();
        let (dir, home, bin) = (base.join("files"), base.join("home"), base.join("bin"));
        for d in [&dir, &home, &bin] {
            std::fs::create_dir(d).unwrap();
        }
        std::fs::write(dir.join("old.rs"), "fn a() {}\n").unwrap();
        std::fs::write(dir.join("new.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        std::fs::write(dir.join(OPTION), "fn a() {}\n").unwrap();
        let calls = base.join("calls.log");
        let log = base.join("canary.log");
        let canary = base.join("canary");
        program(
            &canary,
            &format!("#!/bin/sh\necho ran >> '{}'\n", log.display()),
        );
        let real_path = std::env::var("PATH").unwrap();
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        let script = format!(
            r#"#!/bin/sh
for a in "$@"; do if [ "$a" = version ]; then cat '{bin}/line'; exit 0; fi; done
printf '%s\t%s\n' "${{GIT_CONFIG_PARAMETERS-unset}}" "$*" >> '{calls}'
exec '{real}' "$@"
"#,
            bin = bin.display(),
            calls = calls.display(),
        );
        program(&bin.join("git"), &script);
        Self {
            dir,
            home,
            bin,
            calls,
            canary,
            log,
            real,
            real_path,
            _scratch: scratch,
        }
    }

    /// The stand-in says `line` to `git version`.
    fn says(&self, line: &str) {
        std::fs::write(self.bin.join("line"), format!("{line}\n")).unwrap();
    }

    /// The product with `args` in the files' directory, the stand-in first on `PATH`.
    fn run(&self, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let _ = std::fs::remove_file(&self.calls);
        Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"))
            .current_dir(&self.dir)
            .env_clear()
            .env("HOME", &self.home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", format!("{}:{}", self.bin.display(), self.real_path))
            .envs(extra.iter().copied())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    }

    /// The recorded calls of the last run: `GIT_CONFIG_PARAMETERS` as Git saw it, and the
    /// arguments.
    fn calls(&self) -> Vec<(String, String)> {
        std::fs::read_to_string(&self.calls)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let (env, args) = line.split_once('\t').unwrap();
                (env.to_owned(), args.to_owned())
            })
            .collect()
    }

    fn runs(&self) -> usize {
        let runs = std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .count();
        let _ = std::fs::remove_file(&self.log);
        runs
    }
}

/// The real Git's version line, which must be an audited one (2.55 or 2.56).
fn audited_line(p: &Pair) -> String {
    let out = Command::new(&p.real).arg("version").output().unwrap();
    let line = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    let minor = line
        .strip_prefix("git version 2.")
        .and_then(|rest| rest.split(['.', ' ']).next())
        .and_then(|minor| minor.parse::<u32>().ok());
    assert!(
        minor.is_some_and(|minor| minor == 55 || minor == 56),
        "this member needs an audited Git, 2.55 or 2.56; found {line:?}"
    );
    line
}

/// Vesper's answer 4, item 2, members 1 and 2, and plant 1: with the audited Git and no option the
/// pair answers; with a stand-in reporting 2.57, `--allow-unaudited-git-minor 2.57 OLD NEW` and
/// `... 2.57 -- OLD NEW` give that same answer, byte for byte; with no option it is refused (exit
/// 3, nothing on stdout).
#[test]
fn the_file_pair_takes_the_start_up_option_first() {
    let p = Pair::new("accepted");
    p.says(&audited_line(&p));
    let ordinary = p.run(&["old.rs", "new.rs"], &[]);
    assert_eq!(
        ordinary.status.code(),
        Some(0),
        "(control) the audited Git: {}",
        String::from_utf8_lossy(&ordinary.stderr)
    );
    assert!(!ordinary.stdout.is_empty(), "(control) no answer");
    p.says("git version 2.57.0");
    let refused = p.run(&["old.rs", "new.rs"], &[]);
    assert_eq!(refused.status.code(), Some(3), "2.57.0 with no option");
    assert!(refused.stdout.is_empty(), "2.57.0 with no option answered");
    for args in [
        &[OPTION, "2.57", "old.rs", "new.rs"][..],
        &[OPTION, "2.57", "--", "old.rs", "new.rs"],
    ] {
        let out = p.run(args, &[]);
        assert_eq!(
            (out.status.code(), &out.stdout),
            (Some(0), &ordinary.stdout),
            "the file pair did not take the option in the accepted form {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    // `--` still makes a path of a word spelt like the option
    let out = p.run(&[OPTION, "2.57", "--", OPTION, "new.rs"], &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "`--` before a path spelt like the option: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Vesper's answer 4, item 2, member 3, and plant 2: the option admits exactly the minor it names.
/// 2.58 under `2.57`, a value that is not one exact newer minor, the option twice, the option after
/// the paths, the option before a command it does not serve, and a path spelt like the option with
/// no `--`: each is refused, and no Git but `git version` starts.
#[test]
fn the_file_pair_option_admits_exactly_one_minor_and_every_other_form_is_refused() {
    let p = Pair::new("exact");
    p.says("git version 2.58.0");
    let out = p.run(&[OPTION, "2.57", "old.rs", "new.rs"], &[]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "the option admitted another minor than the one it names: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(p.calls().is_empty(), "Git ran for 2.58.0 under 2.57");
    p.says("git version 2.57.0");
    let out = p.run(&[OPTION, "2.58", "old.rs", "new.rs"], &[]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "a mismatched minor admitted 2.57"
    );
    for args in [
        &[OPTION, "2.56", "old.rs", "new.rs"][..],
        &[OPTION, "2.57.0", "old.rs", "new.rs"],
        &[OPTION, "2.*", "old.rs", "new.rs"],
        &[OPTION, "2.57-2.58", "old.rs", "new.rs"],
        &[OPTION, ">=2.57", "old.rs", "new.rs"],
        &[OPTION, "latest", "old.rs", "new.rs"],
        &[OPTION, "2.57", OPTION, "2.57", "old.rs", "new.rs"],
        &["old.rs", "new.rs", OPTION, "2.57"],
        &["old.rs", OPTION, "2.57", "new.rs"],
        &[OPTION, "2.57", "old.rs"],
        &[OPTION, "2.57"],
        &[OPTION],
        &[
            OPTION, "2.57", "agent", "hook", "stop", "--client", "claude",
        ],
        &[OPTION, "2.57", "rpc", "x"],
        &[OPTION, "2.57", "--stdin-patch"],
        &[OPTION, OPTION, "new.rs"],
    ] {
        let out = p.run(args, &[]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stdout.is_empty(), "{args:?} answered");
        assert!(p.calls().is_empty(), "{args:?}: Git ran");
    }
}

/// Vesper's answer 4, item 2, member 4, and plant 3: with the option admitting 2.57, the Git of
/// the comparison still has `core.hooksPath=/dev/null` and both switches of every audited event on
/// its command line, and an inherited `GIT_CONFIG_PARAMETERS` that defines a hook does not reach
/// it; plain Git with the same variable runs the hook on a command that can fire the event (the
/// positive control).
#[test]
fn the_file_pair_option_disables_no_other_control() {
    let p = Pair::new("controls");
    let parameters = format!(
        "'hook.params.command'='{}' 'hook.params.event'='post-index-change'",
        p.canary.display()
    );
    // the positive control: plain Git in a repository, with the variable, on a refresh
    let repo = p.home.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let plain = |args: &[&str]| {
        Command::new(&p.real)
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_PARAMETERS", &parameters)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()
            .unwrap()
    };
    let _ = plain(&["init", "-q"]);
    std::fs::write(repo.join("t.txt"), "t\n").unwrap();
    let _ = plain(&["add", "t.txt"]);
    assert!(
        p.runs() >= 1,
        "(control) plain Git did not run the hook GIT_CONFIG_PARAMETERS defines"
    );
    p.says("git version 2.57.0");
    let out = p.run(
        &[OPTION, "2.57", "old.rs", "new.rs"],
        &[("GIT_CONFIG_PARAMETERS", parameters.as_str())],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = p.calls();
    assert!(!calls.is_empty(), "no Git ran");
    for (env, args) in &calls {
        assert_eq!(
            env, "unset",
            "the option let GIT_CONFIG_PARAMETERS reach Git: {args}"
        );
        assert!(
            args.contains("-c core.hooksPath=/dev/null"),
            "the option took core.hooksPath away: {args}"
        );
        for event in deep_diff_forge_core::git::HOOK_EVENTS {
            for key in ["enabled", "parallel"] {
                assert!(
                    args.contains(&format!("-c hook.{event}.{key}=false")),
                    "the option took the switch hook.{event}.{key} away: {args}"
                );
            }
        }
    }
    assert_eq!(p.runs(), 0, "a configuration hook ran under the option");
}

/// Vesper's answer 4, item 2, member 5: the usage and the refusal's remedy name a form the binary
/// takes: the remedy's own words, run as they say, admit the minor.
#[test]
fn the_file_pair_usage_and_remedy_name_a_form_it_takes() {
    let p = Pair::new("remedy");
    let help = p.run(&["old.rs", "new.rs", "--help"], &[]);
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(
        help.contains(&format!(
            "deep-diff-forge [{OPTION} MAJOR.MINOR] [--] <old> <new>"
        )),
        "the usage does not name the option's form: {help}"
    );
    p.says("git version 2.57.0");
    let out = p.run(&["old.rs", "new.rs"], &[]);
    let said = String::from_utf8_lossy(&out.stderr);
    let remedy = format!("may start deep-diff-forge with {OPTION} 2.57");
    assert!(said.contains(&remedy), "the remedy: {said}");
    let out = p.run(&[OPTION, "2.57", "old.rs", "new.rs"], &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "the remedy's form is refused: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
