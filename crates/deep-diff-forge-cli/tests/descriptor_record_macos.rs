//! A record of inherited descriptors on macOS (lane PDOOR of 0.11.2, register KI-460; Vesper's
//! answer 0 on the lane's plan, sections 7 and 10, note 8): measurement only. It asserts nothing,
//! closes nothing and proves nothing about containment: there is no descriptor door off Linux, and
//! macOS is unverified. It writes lines prefixed `PDOOR-MAC-MEASURE` past the harness's capture:
//! the test process's census (what a child it starts holds above descriptor 2: the descriptors it
//! holds open across `exec`), and what a Git the product starts holds when its caller passes it an
//! inheritable pipe (counts, and whether the passed pipe is among them). No descriptor target and
//! no path is written. (Without `unsafe` a descriptor's flags cannot be read by number in Rust
//! here, so a `python3 -I` listing reads them.)
#![cfg(target_os = "macos")]
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes and the environment"
)]

use deep_diff_forge_testkit::Scratch;
use std::io::Write as _;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_deep-diff-forge");

fn say(line: &str) {
    let _ = writeln!(std::io::stderr(), "PDOOR-MAC-MEASURE {line}");
}

/// The stand-in Git's listing: descriptors above 2, those open across `exec`, and whether one of
/// those is the identity in the file named first; then the real Git.
const LISTING: &str = r#"
import fcntl, os, sys
expected = open(sys.argv[1]).read().strip()
listed = inheritable = passed = 0
for name in os.listdir("/dev/fd"):
    fd = int(name)
    if fd <= 2:
        continue
    try:
        flags = fcntl.fcntl(fd, fcntl.F_GETFD)
        stat = os.fstat(fd)
    except OSError:
        continue
    listed += 1
    if not flags & fcntl.FD_CLOEXEC:
        inheritable += 1
        if "%d:%d" % (stat.st_dev, stat.st_ino) == expected:
            passed = 1
print("git above-2=%d inheritable=%d passed-pipe=%d" % (listed, inheritable, passed))
"#;

#[test]
fn pdoor_macos_record() {
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    let scratch = Scratch::new("pdoor-mac");
    let base = std::fs::canonicalize(scratch.path()).unwrap();
    let (root, bin) = (base.join("repo"), base.join("bin"));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&bin).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=ddf",
                "-c",
                "user.email=ddf@example.invalid",
            ])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    };
    std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
    let made = git(&["init", "-q"]) && git(&["add", "-A"]) && git(&["commit", "-q", "-m", "base"]);
    std::fs::write(root.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    if !made {
        say("no repository could be made: nothing measured");
        return;
    }
    let real = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default();
    let expected = base.join("expected");
    let log = base.join("git.log");
    std::fs::write(bin.join("listing.py"), LISTING).unwrap();
    let script = format!(
        "#!/bin/sh\npython3 -I '{listing}' '{expected}' >> '{log}' 2>&1 || echo 'git listing failed' >> '{log}'\nexec '{real}' \"$@\"\n",
        listing = bin.join("listing.py").display(),
        expected = expected.display(),
        log = log.display(),
    );
    let made = Command::new("/bin/sh")
        .args([
            "-c",
            "printf '%s' \"$2\" > \"$1\" && chmod 700 \"$1\"",
            "sh",
        ])
        .arg(bin.join("git"))
        .arg(&script)
        .status()
        .is_ok_and(|status| status.success());
    if !made {
        say("the stand-in Git could not be written: nothing measured");
        return;
    }
    // The test process's census: what it passes to a child it starts (a child holds exactly the
    // descriptors open across `exec`), read by the same listing.
    std::fs::write(&expected, "none").unwrap();
    let census = Command::new("python3")
        .arg("-I")
        .arg(bin.join("listing.py"))
        .arg(&expected)
        .stdin(Stdio::null())
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .replace("git ", "")
        })
        .unwrap_or_else(|_| "python3 unavailable".to_owned());
    say(&format!("entry passed-to-a-child: {census}"));
    let (pipe_read, pipe_write) = std::io::pipe().unwrap();
    let identity = nix::sys::stat::fstat(&pipe_read)
        .map(|stat| format!("{}:{}", stat.st_dev, stat.st_ino))
        .unwrap_or_default();
    std::fs::write(&expected, &identity).unwrap();
    let _ = fcntl(&pipe_read, FcntlArg::F_SETFD(FdFlag::empty()));
    let out = Command::new(BIN)
        .arg("--git-working-tree")
        .current_dir(&root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .stdin(Stdio::null())
        .output();
    drop((pipe_read, pipe_write));
    say(&format!(
        "product exit={:?}",
        out.ok().and_then(|out| out.status.code())
    ));
    for line in std::fs::read_to_string(&log).unwrap_or_default().lines() {
        say(line);
    }
}
