//! QV2-MEASURE (lane CARRY of 0.11.3, a CI-only measurement for Vesper's answers 0 (section 7) and
//! 2 (point 1); never merged). It RECORDS, with lines that begin `QV2-MEASURE`, written to the
//! standard error past the test harness's capture, and claims only what it records on the platform
//! it ran on:
//!
//! 1. the platform: `uname -a`, `sw_vers` (macOS), the scratch's file system; the Git first on
//!    `PATH` and `/usr/bin/git` (Apple's on macOS), each `git version` line;
//! 2. a held close-on-exec directory descriptor `N` (`std::fs::File::open`, as the product's
//!    held directories are), its device:inode, and a child that `std::process::Command` starts with
//!    `current_dir` `/dev/fd/N` and `/dev/fd/N/a` (on Linux also `/proc/self/fd/N` and
//!    `/proc/self/fd/N/a`, the control): its exit status, its `pwd -P`, the device:inode of its
//!    working directory, the `id` file it finds, and its own descriptor census after exec (whether
//!    it holds `N`);
//! 3. for each Git (`PATH`'s and `/usr/bin/git`, labelled): at each form, `git rev-parse
//!    --show-toplevel`, `git add` (an index-writing, event-capable command) with a recording
//!    `post-index-change` hook (its `pwd -P`, device:inode, `id`, its census, and a marker file it
//!    makes in its working directory), and where the marker and the index entry landed;
//! 4. the same after the held tree is renamed away and a repository is put at its old name, before
//!    the spawn; and, as the negative control, the child started by the old name;
//! 5. a start through a closed descriptor number and through a descriptor of another directory;
//! 6. the capability probe's environment with `HOME=/dev/null` and with `HOME` a name that does not
//!    exist, each with `GIT_CONFIG_GLOBAL=/dev/null` and `GIT_CONFIG_NOSYSTEM=1`: each command's exit
//!    status and whether a configuration hook's marker appeared, for each Git.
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
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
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

/// The shell words that print the working directory's device:inode (GNU or BSD `stat`).
const HERE_ID: &str = "stat -c '%d:%i' . 2>/dev/null || stat -f '%d:%i' .";

/// The shell words that print this shell's own open descriptors 0 to 63 after exec (tested one by
/// one: no listing process of its own), and what descriptor `N` (the first argument) is here.
const CENSUS: &str = "printf 'fds='; n=0; while [ $n -lt 64 ]; do [ -e /dev/fd/$n ] && printf '%s ' $n; \
                      n=$((n+1)); done; if [ -e /dev/fd/$1 ]; then printf ' N=%s:present:' \"$1\"; \
                      (stat -L -c '%d:%i' /dev/fd/$1 2>/dev/null || stat -L -f '%d:%i' /dev/fd/$1 2>&1); \
                      else printf ' N=%s:absent' \"$1\"; fi; true";

/// A shell in `cwd` that prints its `pwd -P`, its working directory's device:inode, the `id` it
/// finds there and its descriptor census (whether it holds `fd`).
fn where_am_i(cwd: &str, fd: i32) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            &format!("pwd -P; {HERE_ID}; cat id 2>&1; {CENSUS}"),
            "sh",
            &fd.to_string(),
        ])
        .current_dir(cwd);
    command
}

/// `git` (a program path) in `cwd` with the system and global configuration off.
fn git(program: &str, cwd: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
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
/// `post-index-change` hook that appends to `log` its `pwd -P`, device:inode, `id` and census
/// (of descriptor `fd`), and makes `hook-marker` in its working directory.
fn repository(dir: &Path, name: &str, log: &Path, fd: &str) {
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("id"), format!("{name}\n")).unwrap();
    std::fs::write(dir.join("a/id"), format!("{name}-a\n")).unwrap();
    let ran = run(
        &format!("setup git init {name}"),
        &mut git("git", dir.to_str().unwrap(), &["init", "-q", "."]),
    );
    assert!(ran.is_some(), "setup: git init failed in {}", dir.display());
    let hook = dir.join(".git/hooks/post-index-change");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let census = CENSUS.replace("$1", fd);
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n{{ printf 'hook ran: pwd=%s here=%s id=%s ' \"$(pwd -P)\" \"$({HERE_ID})\" \"$(cat id 2>&1)\"; {census}; echo; }} >> '{}' 2>&1\n: > hook-marker\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The device:inode of `path`'s directory, as `std` reads it.
fn id_of(path: &Path) -> String {
    std::fs::metadata(path)
        .map_or_else(|e| format!("({e})"), |m| format!("{}:{}", m.dev(), m.ino()))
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

/// The Gits to run: `PATH`'s, and `/usr/bin/git` where it exists.
fn gits() -> Vec<(&'static str, &'static str)> {
    let mut gits = vec![("path-git", "git")];
    if Path::new("/usr/bin/git").exists() {
        gits.push(("usr-bin-git", "/usr/bin/git"));
    }
    gits
}

/// Where things landed: the marker in each tree, and the index entry `file` in each tree's index.
fn landed(label: &str, trees: &[(&str, &Path)], file: &str) {
    for (name, tree) in trees {
        let marker = tree.join("hook-marker").exists();
        let _ = std::fs::remove_file(tree.join("hook-marker"));
        let indexed = Command::new("git")
            .current_dir(tree)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(["ls-files", "--", file, &format!("a/{file}")])
            .output()
            .map_or_else(|e| format!("({e})"), |out| one_line(&out.stdout));
        record(&format!(
            "{label} landed in {name} ({}): hook-marker={marker} index-has-{file}=[{indexed}]",
            tree.display()
        ));
    }
}

/// Phase `phase` for the held descriptor `fd`: every form, the shell and each Git. Returns what
/// the shell printed at `/proc/self/fd/N` (Linux), for the control.
fn look(phase: &str, fd: i32, logs: &[(&str, &Path)], trees: &[(&str, &Path)]) -> Option<String> {
    let mut control = None;
    for (form, cwd) in forms(fd) {
        let printed = run(
            &format!("{phase} sh {form} cwd={cwd}"),
            &mut where_am_i(&cwd, fd),
        );
        if form == "proc-self-fd" {
            control = printed;
        }
        for (label, program) in gits() {
            run(
                &format!("{phase} {label} rev-parse {form}"),
                &mut git(program, &cwd, &["rev-parse", "--show-toplevel"]),
            );
            let file = format!("f-{phase}-{label}-{form}");
            let made = Command::new("/bin/sh")
                .args(["-c", "printf x > \"$1\"", "sh", &file])
                .current_dir(&cwd)
                .status();
            record(&format!("{phase} {label} write {file}: {made:?}"));
            run(
                &format!("{phase} {label} add {form}"),
                &mut git(program, &cwd, &["add", "--", &file]),
            );
            for (name, log) in logs {
                let text = std::fs::read_to_string(log).unwrap_or_default();
                record(&format!(
                    "{phase} {label} hook log {name} after {form}: [{}]",
                    one_line(text.as_bytes())
                ));
                let _ = std::fs::write(log, "");
            }
            landed(&format!("{phase} {label} {form}"), trees, &file);
        }
    }
    control
}

/// The capability probe's environment, `HOME` as given, for each Git.
fn probe_environment(scratch: &Path, label: &str, home: &str) {
    for (git_label, program) in gits() {
        let probe = scratch.join(format!("probe-{label}-{git_label}"));
        std::fs::create_dir_all(&probe).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let probe_git = |args: &[&str]| {
            let mut command = Command::new(program);
            command
                .env_clear()
                .env("PATH", &path)
                .env("HOME", home)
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
        let at = format!("{label} {git_label}");
        run(
            &format!("{at} git init"),
            &mut probe_git(&["init", "-q", "."]),
        );
        let _ = std::fs::write(probe.join("f"), "f\n");
        run(&format!("{at} git add"), &mut probe_git(&["add", "f"]));
        run(
            &format!("{at} git config hook command"),
            &mut probe_git(&["config", "hook.ddfprobe.command", ": >ddf-probe-ran"]),
        );
        run(
            &format!("{at} git config hook event"),
            &mut probe_git(&["config", "hook.ddfprobe.event", "post-index-change"]),
        );
        run(
            &format!("{at} git diff --quiet"),
            &mut probe_git(&["diff", "--quiet"]),
        );
        run(
            &format!("{at} git status"),
            &mut probe_git(&["status", "--porcelain"]),
        );
        record(&format!(
            "{at} configuration hook marker: exists={}",
            probe.join("ddf-probe-ran").exists()
        ));
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "one measurement in its order")]
fn qv2_measure_records_descriptor_working_directories() {
    let scratch: PathBuf = std::env::temp_dir().join(format!("qv2-measure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let scratch = std::fs::canonicalize(&scratch).unwrap();
    record(&format!(
        "platform os={} arch={} scratch={}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        scratch.display()
    ));
    run("uname -a", Command::new("uname").arg("-a"));
    if cfg!(target_os = "macos") {
        run("sw_vers", &mut Command::new("sw_vers"));
        run(
            "scratch file system",
            Command::new("/bin/sh").args([
                "-c",
                "d=$(df -P \"$1\" | tail -1); echo \"df: $d\"; m=$(echo \"$d\" | awk '{print $6}'); mount | grep \" on $m \"",
                "sh",
                scratch.to_str().unwrap(),
            ]),
        );
    } else {
        run(
            "scratch file system",
            Command::new("stat").args(["-f", "-c", "%T", scratch.to_str().unwrap()]),
        );
    }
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
    let moved = scratch.join("held-moved");
    let held_log = scratch.join("held-hook.log");
    let swapped_log = scratch.join("swapped-hook.log");

    std::fs::create_dir_all(&held).unwrap();
    let dir = std::fs::File::open(&held).unwrap();
    let fd = dir.as_raw_fd();
    repository(&held, "held", &held_log, &fd.to_string());
    let _ = std::fs::write(&held_log, "");
    let pinned = dir
        .metadata()
        .map_or_else(|e| format!("({e})"), |m| format!("{}:{}", m.dev(), m.ino()));
    record(&format!(
        "held descriptor fd={fd} (std opens it close-on-exec) identity={pinned} held-by-name={}",
        id_of(&held)
    ));
    let logs = [
        ("held", held_log.as_path()),
        ("swapped", swapped_log.as_path()),
    ];

    // before the swap (the trees by their names at this moment)
    let control = look("before-swap", fd, &logs, &[("held", held.as_path())]);

    // the swap: the held tree renamed away, a repository put at its old name, before the spawn
    std::fs::rename(&held, &moved).unwrap();
    repository(&held, "swapped", &swapped_log, &fd.to_string());
    let _ = std::fs::write(&swapped_log, "");
    record(&format!(
        "swap done: held renamed to {} (identity {}), a repository 'swapped' at {} (identity {}); the descriptor's identity {}",
        moved.display(),
        id_of(&moved),
        held.display(),
        id_of(&held),
        dir.metadata()
            .map_or_else(|e| format!("({e})"), |m| format!("{}:{}", m.dev(), m.ino()))
    ));
    look(
        "after-swap",
        fd,
        &logs,
        &[
            ("held (moved)", moved.as_path()),
            ("swapped", held.as_path()),
        ],
    );
    // the by-name negative control: the child started at the old name
    let name = held.to_str().unwrap().to_owned();
    run("after-swap sh by-name", &mut where_am_i(&name, fd));
    for (label, program) in gits() {
        run(
            &format!("after-swap {label} rev-parse by-name"),
            &mut git(program, &name, &["rev-parse", "--show-toplevel"]),
        );
    }

    // a closed descriptor number (900: no descriptor of this test is that high), and a
    // descriptor of another directory
    let closed = 900;
    let other = scratch.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("id"), "other\n").unwrap();
    let other_dir = std::fs::File::open(&other).unwrap();
    let other_fd = other_dir.as_raw_fd();
    record(&format!(
        "closed number {closed} (open now: {}); other directory's descriptor {other_fd} identity {}",
        Path::new(&format!("/dev/fd/{closed}")).exists(),
        id_of(&other)
    ));
    run(
        &format!("closed sh cwd=/dev/fd/{closed}"),
        &mut where_am_i(&format!("/dev/fd/{closed}"), closed),
    );
    run(
        &format!("other sh cwd=/dev/fd/{other_fd}"),
        &mut where_am_i(&format!("/dev/fd/{other_fd}"), other_fd),
    );
    drop(other_dir);
    drop(dir);
    run(
        &format!("after-drop sh cwd=/dev/fd/{fd}"),
        &mut where_am_i(&format!("/dev/fd/{fd}"), fd),
    );

    // the capability probe's environment
    probe_environment(&scratch, "home-dev-null", "/dev/null");
    probe_environment(&scratch, "home-missing", "/nonexistent-ddf-qv2/home");

    let _ = std::fs::remove_dir_all(&scratch);
    if cfg!(target_os = "linux") {
        let control = control.unwrap_or_default();
        assert!(
            control.contains("| held |"),
            "the Linux control: /proc/self/fd/N before the swap did not land in the held directory: {control}"
        );
    }
}
