//! QV2-MEASURE (lane CARRY of 0.11.3, a CI-only measurement for Vesper's answer 0, section 7; never
//! merged). It RECORDS, with lines that begin `QV2-MEASURE`, written to the standard error past the
//! test harness's capture, and claims nothing:
//!
//! 1. whether a child that `std::process::Command` starts can take as its working directory
//!    `/dev/fd/N` and `/dev/fd/N/a` for a held close-on-exec directory descriptor `N` (and, on
//!    Linux, `/proc/self/fd/N` and `/proc/self/fd/N/a`, the control): its exit status, what its
//!    `pwd -P` prints, and the `id` file it finds there;
//! 2. the same after the held directory is renamed away and another one is put at its name (and,
//!    as the by-name control, the child started at the name);
//! 3. the same with the runner's Git: `git rev-parse --show-toplevel` and `git add` (an
//!    event-capable command) in a repository whose `post-index-change` hook records its `pwd -P`
//!    and its `id`; the `git version` line of the Git first on `PATH`, where that is, and
//!    `/usr/bin/git version`;
//! 4. `HOME` set to a name that does not exist with `GIT_CONFIG_NOSYSTEM=1` and
//!    `GIT_CONFIG_GLOBAL=/dev/null` (the capability probe's environment): each command's exit
//!    status.
//!
//! Every step that fails records its error and the test goes on. The test fails only where its
//! Linux control fails: on Linux, `/proc/self/fd/N` before the swap must land in the held directory.

#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "a CI-only measurement of how a child takes its working directory: it starts processes itself and uses the system's temporary directory (the core crate has no test kit)"
)]

use std::io::Write as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn record(line: &str) {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "QV2-MEASURE {line}");
}

fn one_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().replace('\n', " | ")
}

/// Run `command`; record `label`, its exit status, its standard output and error on one line.
/// Returns its standard output, or `None` where it could not start or did not exit 0.
fn run(label: &str, command: &mut Command) -> Option<String> {
    match command.output() {
        Ok(out) => {
            record(&format!(
                "{label}: status={} stdout=[{}] stderr=[{}]",
                out.status,
                one_line(&out.stdout),
                one_line(&out.stderr)
            ));
            out.status.success().then(|| one_line(&out.stdout))
        }
        Err(e) => {
            record(&format!("{label}: could not start: {e}"));
            None
        }
    }
}

/// A shell in `cwd` that prints its `pwd -P` and the `id` it finds there.
fn where_am_i(cwd: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "pwd -P; cat id 2>&1"]).current_dir(cwd);
    command
}

/// Git in `cwd` with the system and global configuration off.
fn git(cwd: &str, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("LC_ALL", "C")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args);
    command
}

/// Make `dir` a repository with `id` files (`<name>` at the top, `<name>-a` in `a`) and a
/// `post-index-change` hook that appends its `pwd -P` and its `id` to `log`.
fn repository(dir: &Path, name: &str, log: &Path) {
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("id"), format!("{name}\n")).unwrap();
    std::fs::write(dir.join("a/id"), format!("{name}-a\n")).unwrap();
    let ran = run(
        &format!("setup git init {name}"),
        &mut git(dir.to_str().unwrap(), &["init", "-q", "."]),
    );
    assert!(ran.is_some(), "setup: git init failed in {}", dir.display());
    let hook = dir.join(".git/hooks/post-index-change");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n{{ printf 'hook ran: pwd=%s id=' \"$(pwd -P)\"; cat id 2>&1; }} >> '{}'\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The working-directory forms for the held descriptor `fd`.
fn forms(fd: i32) -> Vec<(String, String)> {
    let mut forms = vec![
        ("dev-fd".to_owned(), format!("/dev/fd/{fd}")),
        ("dev-fd-child".to_owned(), format!("/dev/fd/{fd}/a")),
    ];
    if cfg!(target_os = "linux") {
        forms.push(("proc-self-fd".to_owned(), format!("/proc/self/fd/{fd}")));
        forms.push((
            "proc-self-fd-child".to_owned(),
            format!("/proc/self/fd/{fd}/a"),
        ));
    }
    forms
}

/// Phase `phase` of steps 1 and 3 for the held descriptor `fd`: every form, the shell and Git.
/// Returns what the shell printed at `/proc/self/fd/N` (Linux), for the control.
fn look(phase: &str, fd: i32, logs: &[(&str, &Path)]) -> Option<String> {
    let mut control = None;
    for (form, cwd) in forms(fd) {
        let printed = run(
            &format!("{phase} sh {form} cwd={cwd}"),
            &mut where_am_i(&cwd),
        );
        if form == "proc-self-fd" {
            control = printed;
        }
        run(
            &format!("{phase} git rev-parse {form}"),
            &mut git(&cwd, &["rev-parse", "--show-toplevel"]),
        );
        let file = format!("f-{phase}-{form}");
        let made = Command::new("/bin/sh")
            .args(["-c", "printf x > \"$1\"", "sh", &file])
            .current_dir(&cwd)
            .status();
        record(&format!("{phase} write {file} {form}: {made:?}"));
        run(
            &format!("{phase} git add {form}"),
            &mut git(&cwd, &["add", "--", &file]),
        );
        for (name, log) in logs {
            let text = std::fs::read_to_string(log).unwrap_or_default();
            record(&format!(
                "{phase} hook log {name} after {form}: [{}]",
                one_line(text.as_bytes())
            ));
            let _ = std::fs::write(log, "");
        }
    }
    control
}

#[test]
#[expect(clippy::too_many_lines, reason = "one measurement in its order")]
fn qv2_measure_records_descriptor_working_directories() {
    let scratch: PathBuf = std::env::temp_dir().join(format!("qv2-measure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    record(&format!(
        "platform os={} arch={} scratch={}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        scratch.display()
    ));
    run("git version (PATH)", Command::new("git").arg("version"));
    run(
        "which git",
        Command::new("/bin/sh").args(["-c", "command -v git; ls -l \"$(command -v git)\""]),
    );
    if Path::new("/usr/bin/git").exists() {
        run(
            "/usr/bin/git version",
            Command::new("/usr/bin/git").arg("version"),
        );
    }

    let held = scratch.join("held");
    let held_log = scratch.join("held-hook.log");
    let swapped_log = scratch.join("swapped-hook.log");
    repository(&held, "held", &held_log);
    let _ = std::fs::write(&held_log, "");
    let dir = std::fs::File::open(&held).unwrap();
    let fd = dir.as_raw_fd();
    record(&format!(
        "held descriptor fd={fd} (std opens it close-on-exec)"
    ));
    let logs = [
        ("held", held_log.as_path()),
        ("swapped", swapped_log.as_path()),
    ];

    // 1 and 3, before the swap
    let control = look("before-swap", fd, &logs);

    // 2 and 3, after the swap: the held directory renamed away, another put at its name
    let moved = scratch.join("held-moved");
    std::fs::rename(&held, &moved).unwrap();
    repository(&held, "swapped", &swapped_log);
    let _ = std::fs::write(&swapped_log, "");
    record(&format!(
        "swap done: held renamed to {}, a repository 'swapped' at {}",
        moved.display(),
        held.display()
    ));
    look("after-swap", fd, &logs);
    // the by-name control: the child started at the name
    let name = held.to_str().unwrap().to_owned();
    run("after-swap sh by-name", &mut where_am_i(&name));
    run(
        "after-swap git rev-parse by-name",
        &mut git(&name, &["rev-parse", "--show-toplevel"]),
    );
    drop(dir);

    // 4: HOME that does not exist, the probe's environment
    let probe = scratch.join("probe");
    std::fs::create_dir_all(&probe).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let probe_git = |args: &[&str]| {
        let mut command = Command::new("git");
        command
            .env_clear()
            .env("PATH", &path)
            .env("HOME", "/nonexistent-ddf-qv2/home")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("LC_ALL", "C")
            .current_dir(&probe)
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args);
        command
    };
    run(
        "home-missing git init",
        &mut probe_git(&["init", "-q", "."]),
    );
    let _ = std::fs::write(probe.join("f"), "f\n");
    run("home-missing git add", &mut probe_git(&["add", "f"]));
    run(
        "home-missing git config hook command",
        &mut probe_git(&["config", "hook.ddfprobe.command", ": >ddf-probe-ran"]),
    );
    run(
        "home-missing git config hook event",
        &mut probe_git(&["config", "hook.ddfprobe.event", "post-index-change"]),
    );
    run(
        "home-missing git diff --quiet",
        &mut probe_git(&["diff", "--quiet"]),
    );
    run(
        "home-missing git status",
        &mut probe_git(&["status", "--porcelain"]),
    );
    record(&format!(
        "home-missing configuration hook marker after git diff: exists={}",
        probe.join("ddf-probe-ran").exists()
    ));

    let _ = std::fs::remove_dir_all(&scratch);
    if cfg!(target_os = "linux") {
        let control = control.unwrap_or_default();
        assert!(
            control.ends_with("| held"),
            "the Linux control: /proc/self/fd/N before the swap did not land in the held directory: {control}"
        );
    }
}
