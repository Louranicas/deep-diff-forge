// Module index: docs/ARCHITECTURE.md#crates-as-built-030
//! Test-only helpers for the workspace (DDF-TEST-TMPLEAK-001).
//!
//! A test that needs a file or directory on disk takes a [`Scratch`]: a fresh, owner-private
//! directory under the system temp dir, removed with everything in it when the guard drops,
//! whether the test passes or panics. This is the only place the workspace reads
//! `std::env::temp_dir()`: `clippy.toml` disallows it everywhere else, and
//! `crates/deep-diff-forge-cli/tests/contract.rs` scans every source file for it, because
//! integration tests opt out of `disallowed_methods` file by file.
//!
//! Before this, about 100 call sites built `temp_dir()/ddf-<name>-<pid>` by hand and many never
//! removed it: one clean run of the daemon and core tests left 37 directories behind.
//!
//! A test that needs another process to hold a lock the product takes calls [`hold_lock`]: one
//! holder for Linux and macOS, used by the hook and council tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub mod rerun;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// Whether the review council may start a program on the system the tests run on: Linux only
/// (KI-454, lane MACX). Elsewhere every council operation that may start Git, a reviewer, a
/// provider probe, Podman or tuicr refuses before starting one. The tests' own knowledge, kept
/// apart from the product's check, so a change to that check is seen by the tests.
pub const COUNCIL_STARTS_PROGRAMS: bool = cfg!(target_os = "linux");

/// The standard error of a council command that may start a program, where
/// [`COUNCIL_STARTS_PROGRAMS`] is false: it refuses before starting one (KI-454, lane MACX).
pub const COUNCIL_OFF_LINUX_LINE: &str = "error: council: this operation requires Linux because the council cannot ensure inherited descriptors are closed on this system; no program was started";

/// What a council command's refusal off Linux shows by itself: exit 4, a standard error that is
/// exactly [`COUNCIL_OFF_LINUX_LINE`] and one line feed, and nothing on standard output. Returns
/// the mismatches, empty when it shows all three; that no program started is each test's own
/// evidence (its stand-ins' logs).
#[must_use]
pub fn council_off_linux_mismatches(
    code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
) -> Vec<String> {
    let mut wrong = Vec::new();
    if code != Some(4) {
        wrong.push(format!("exit {code:?}, expected Some(4)"));
    }
    if stderr != format!("{COUNCIL_OFF_LINUX_LINE}\n").as_bytes() {
        wrong.push(format!(
            "standard error is not the one line: {:?}",
            String::from_utf8_lossy(stderr)
        ));
    }
    if !stdout.is_empty() {
        wrong.push(format!(
            "standard output is not empty: {:?}",
            String::from_utf8_lossy(stdout)
        ));
    }
    wrong
}

/// The longest path a Unix socket's address holds on this system, its NUL not counted: 107 bytes on
/// Linux, 103 on macOS.
pub const SOCKET_PATH_MOST: usize = size_of::<nix::libc::sockaddr_un>()
    - std::mem::offset_of!(nix::libc::sockaddr_un, sun_path)
    - 1;

/// The scratch directory of `label` under `root`, the `n`th of the process `pid`.
fn scratch_at(root: &Path, label: &str, pid: u32, n: u64) -> PathBuf {
    root.join(format!("ddf-{label}-{pid}-{n}"))
}

/// `label`, its end cut only where, and as far as, the socket at `inside` the scratch directory
/// needs it to fit [`SOCKET_PATH_MOST`]; at least one letter of it stays, or the words that say
/// why it cannot.
fn socket_label<'a>(
    root: &Path,
    label: &'a str,
    (pid, n): (u32, u64),
    inside: &str,
) -> Result<&'a str, String> {
    let length = scratch_at(root, label, pid, n)
        .join(inside)
        .as_os_str()
        .len();
    match label
        .len()
        .checked_sub(length.saturating_sub(SOCKET_PATH_MOST))
    {
        Some(kept @ 1..) => Ok(&label[..kept]),
        _ => Err(format!(
            "the temp directory is too long for this test's Unix socket: {} is {} bytes, so the socket's shortest path is {} bytes, and a Unix socket path is at most {SOCKET_PATH_MOST} here; set TMPDIR to a shorter directory",
            root.display(),
            root.as_os_str().len(),
            length - label.len() + 1
        )),
    }
}

/// A fresh, owner-private (0700) directory that is removed, contents and all, when dropped.
///
/// Name it after the test (`Scratch::new("eval-fifo")`); the directory is
/// `<temp>/ddf-<label>-<pid>-<n>`, unique within the process and across concurrent processes.
#[must_use = "a Scratch removes its directory when dropped: bind it to a named variable"]
#[derive(Debug)]
pub struct Scratch(PathBuf);

impl Scratch {
    /// Creates the directory.
    ///
    /// # Panics
    ///
    /// If `label` is empty or holds anything but ASCII letters, digits, `-` and `_` (so it cannot
    /// name a path outside the temp dir), or if the directory cannot be created.
    pub fn new(label: &str) -> Self {
        Self::made(label, NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// Creates the directory for a test that binds or connects a Unix socket at `inside` it, and
    /// that socket's path, which fits this system's socket address whatever the temp dir's length
    /// within reason (KI-486): where the path would be too long, the label's end is cut. The path
    /// also fits by the temp dir's name without links, which a test may use. Keep `inside` short:
    /// with 8 bytes (`s/d.sock`) a temp dir of 80 still fits on Linux.
    ///
    /// # Panics
    ///
    /// As [`Scratch::new`]; where even one letter of the label does not fit, with words that say so.
    pub fn for_socket(label: &str, inside: &str) -> (Self, PathBuf) {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let given = temp_root();
        let real = std::fs::canonicalize(&given).unwrap_or_default();
        let root = std::cmp::max_by_key(given, real, |root| root.as_os_str().len());
        let label = socket_label(&root, label, (std::process::id(), n), inside)
            .unwrap_or_else(|why| panic!("{why}"));
        let scratch = Self::made(label, n);
        let socket = scratch.join(inside);
        (scratch, socket)
    }

    fn made(label: &str, n: u64) -> Self {
        assert!(
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "a Scratch label is ASCII letters, digits, `-` and `_`: {label:?}"
        );
        let path = scratch_at(&temp_root(), label, std::process::id(), n);
        // Left by an earlier process that had this pid and was killed before its guards ran.
        remove_tree(&path).unwrap_or_else(|e| panic!("clear stale {}: {e}", path.display()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&path)
            .unwrap_or_else(|e| panic!("create {}: {e}", path.display()));
        Self(path)
    }

    /// The directory itself.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// A path inside the directory (nothing is created).
    #[must_use]
    pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.0.join(relative)
    }

    /// Writes `contents` to `name` inside the directory, creating parent directories, and
    /// returns its path.
    ///
    /// # Panics
    ///
    /// If a parent directory cannot be created or the file cannot be written.
    pub fn write(&self, name: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .unwrap_or_else(|e| panic!("create {}: {e}", parent.display()));
        }
        std::fs::write(&path, contents).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
        path
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    /// Removes the directory. A failure panics, so a leak fails the test instead of piling up,
    /// except while the test is already panicking (a second panic would abort the run).
    fn drop(&mut self) {
        if let Err(e) = remove_tree(&self.0)
            && !std::thread::panicking()
        {
            panic!(
                "scratch directory {} was not removed: {e}",
                self.0.display()
            );
        }
    }
}

/// The holder [`hold_lock`] runs: an exclusive `flock(2)` on `argv[1]` (opened for appending, so
/// made when it is not there), then `argv[2]` made to say so, then a wait while `argv[3]` exists.
const HOLD: &str = "import fcntl, os, sys, time
f = open(sys.argv[1], 'a')
fcntl.flock(f, fcntl.LOCK_EX)
open(sys.argv[2], 'w').close()
while os.path.exists(sys.argv[3]):
    time.sleep(0.02)
";

/// Holds an exclusive `flock(2)` lock on `path` (made when it is not there) from another process
/// until `go` is removed, and returns that process once the lock is held. It then exits 0; it
/// also ends when the directory that holds `go` is removed.
///
/// The lock is the one the product takes (`flock(2)`, `LOCK_EX`), taken by `python3`'s
/// `fcntl.flock`, which Linux and macOS both have. `flock(1)` is util-linux's: macOS has none,
/// and the 0.11.0 macOS CI run failed five tests at its spawn. The holder is the one process
/// with `path` open (its pid is the child's).
///
/// # Panics
///
/// If `go` cannot be written, `python3` cannot be started, or the holder ends or has not taken
/// the lock within 20 s.
#[must_use = "the holder keeps the lock until `go` is removed: wait for it after that"]
#[expect(
    clippy::disallowed_methods,
    reason = "a test helper: starts the lock holder and polls, under a 20 s bound, for its lock"
)]
pub fn hold_lock(path: &Path, go: &Path) -> std::process::Child {
    std::fs::write(go, "").unwrap_or_else(|e| panic!("write {}: {e}", go.display()));
    let held = go.with_extension("held");
    let mut child = std::process::Command::new("python3")
        .args(["-I", "-c", HOLD])
        .arg(path)
        .arg(&held)
        .arg(go)
        .stdin(std::process::Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("start python3 to hold {}: {e}", path.display()));
    let asked = std::time::Instant::now();
    while !held.exists() {
        if let Ok(Some(status)) = child.try_wait() {
            panic!("the holder of {} ended ({status})", path.display());
        }
        assert!(
            asked.elapsed() < std::time::Duration::from_secs(20),
            "no lock on {} after 20 s",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child
}

/// The system temp dir (`$TMPDIR`, else `/tmp`): the one reviewed door to it.
#[expect(
    clippy::disallowed_methods,
    reason = "the testkit is the workspace's single door to the temp dir (DDF-TEST-TMPLEAK-001)"
)]
fn temp_root() -> PathBuf {
    std::env::temp_dir()
}

/// Removes `path` and everything under it; absent is success. A test may leave a directory it
/// made read-only (to provoke a refusal), so on failure every directory under `path` is made
/// owner-writable and the removal is tried once more. Symlinks are removed, never followed.
fn remove_tree(path: &Path) -> std::io::Result<()> {
    if std::fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    make_owner_writable(path);
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn make_owner_writable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        if !meta.is_dir() {
            return;
        }
        let mode = meta.permissions().mode() | 0o700;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                make_owner_writable(&entry.path());
            }
        }
    }
}

/// The canary (lane GDOOR ruling 1, Part L; for lanes GDOOR and PDOOR): a native executable built
/// for the target from `canary/canary.rs`. Started under any name, it appends its arguments to the
/// file named as the file the kernel started with `.started` added and, where that is a loader, to
/// the file named as the one `argv[0]` names from the working directory with `.started` added, and
/// exits 97. [`place_canary`] puts it under a name; [`canaries_started`] reads what any placed
/// canary recorded.
pub const CANARY: &str = env!("DDF_TESTKIT_CANARY");

/// [`CANARY`] as `dir/name`: a hard link where the two are on one file system, else a copy made
/// by a child process (`cp`), so no writer of it is ever held in the calling process (a test that
/// writes a file and then executes it can meet `ETXTBSY` under parallel forks).
///
/// # Panics
/// If neither the link nor the copy can be made.
#[expect(
    clippy::disallowed_methods,
    reason = "test helper: the copy is made by `cp` under a plain wait"
)]
#[must_use = "the canary's path names it"]
pub fn place_canary(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    if std::fs::hard_link(CANARY, &path).is_err() {
        let copied = std::process::Command::new("cp")
            .arg(CANARY)
            .arg(&path)
            .status()
            .expect("start cp for the canary");
        assert!(
            copied.success(),
            "the canary could not be copied to {}",
            path.display()
        );
    }
    path
}

/// The lines every canary placed in `dirs` recorded (`NAME: ARGUMENTS`), empty when none of them
/// was started.
#[must_use]
pub fn canaries_started(dirs: &[&Path]) -> Vec<String> {
    let mut lines = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(canary) = name.strip_suffix(".started") {
                let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
                lines.extend(text.lines().map(|line| format!("{canary}: {line}")));
            }
        }
    }
    lines
}

/// The program interpreter (the dynamic loader) a native 64-bit ELF executable names in its
/// `PT_INTERP` segment, `None` where it names none or is not such a file (lane GDOOR ruling 1,
/// Part L: a member runs DDF through it as an explicit loader).
#[must_use]
pub fn interpreter(program: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(program).ok()?;
    let order_little = cfg!(target_endian = "little");
    let number = |at: usize, size: usize| -> Option<u64> {
        let raw = bytes.get(at..at.checked_add(size)?)?;
        let mut value: u64 = 0;
        for index in 0..size {
            let byte = if order_little {
                raw[size - 1 - index]
            } else {
                raw[index]
            };
            value = (value << 8) | u64::from(byte);
        }
        Some(value)
    };
    if bytes.get(..5) != Some(b"\x7fELF\x02".as_slice()) {
        return None;
    }
    let table = usize::try_from(number(32, 8)?).ok()?;
    let size = usize::try_from(number(54, 2)?).ok()?;
    let count = usize::try_from(number(56, 2)?).ok()?;
    for index in 0..count {
        let at = table.checked_add(index.checked_mul(size)?)?;
        if number(at, 4)? != 3 {
            continue;
        }
        let offset = usize::try_from(number(at + 8, 8)?).ok()?;
        let length = usize::try_from(number(at + 32, 8)?).ok()?;
        let text = bytes.get(offset..offset.checked_add(length)?)?;
        let text = text.strip_suffix(b"\0").unwrap_or(text);
        return Some(PathBuf::from(std::str::from_utf8(text).ok()?));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canary started through its own program interpreter as an explicit loader, as `./NAME`
    /// from the directory it is placed in, leaves exactly one record there (lane GDOOR ruling 2,
    /// L2: the kernel started the loader, so the record is the one beside `argv[0]`'s file).
    #[cfg(target_os = "linux")]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: starts the canary through its loader and waits"
    )]
    fn a_canary_started_through_a_loader_leaves_its_record_beside_argv0() {
        let scratch = Scratch::new("testkit-canary-loader");
        let dir = scratch.path();
        let _ = place_canary(dir, "council");
        let loader =
            interpreter(Path::new(CANARY)).expect("the canary names a program interpreter");
        let status = std::process::Command::new(&loader)
            .args(["./council", "x", "y"])
            .current_dir(dir)
            .status()
            .expect("start the canary through its loader");
        assert_eq!(status.code(), Some(97), "the canary's own exit");
        assert_eq!(
            canaries_started(&[dir]),
            vec!["council: ./council x y".to_owned()],
            "exactly one record beside the file argv[0] names"
        );
    }

    #[test]
    fn a_scratch_is_an_empty_private_directory_that_is_gone_after_drop() {
        let scratch = Scratch::new("testkit-basic");
        let path = scratch.path().to_owned();
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let file = scratch.write("a/b/c.txt", "x");
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
        drop(scratch);
        assert!(!path.exists(), "{} survived its guard", path.display());
    }

    /// KI-486: a socket's scratch label is cut only as far as this system's socket path needs, and a
    /// temp dir that leaves no letter of it is refused in words. The longest pid and a counter of
    /// three digits; the path is 26 bytes beside the temp dir and the label.
    #[test]
    fn a_socket_s_label_is_cut_to_fit_and_a_temp_dir_too_long_is_named() {
        const LABEL: &str = "client-cap";
        let at = |root: usize| {
            let root = PathBuf::from(format!("/{}", "t".repeat(root - 1)));
            socket_label(&root, LABEL, (4_194_304, 999), "s/d.sock").map(|label| {
                let path = scratch_at(&root, label, 4_194_304, 999).join("s/d.sock");
                (label, path.as_os_str().len())
            })
        };
        let last = SOCKET_PATH_MOST - 27;
        for root in 2..=last {
            let (label, length) = at(root).unwrap();
            let whole = root + 26 + LABEL.len();
            assert!(LABEL.starts_with(label) && !label.is_empty(), "{label:?}");
            assert_eq!(length, whole.min(SOCKET_PATH_MOST), "a temp dir of {root}");
        }
        assert_eq!(
            at(last + 1).unwrap_err().split_once(" is ").unwrap().1,
            format!(
                "too long for this test's Unix socket: /{} is {} bytes, so the socket's shortest path is {} bytes, and a Unix socket path is at most {SOCKET_PATH_MOST} here; set TMPDIR to a shorter directory",
                "t".repeat(last),
                last + 1,
                SOCKET_PATH_MOST + 1
            )
        );
        #[cfg(target_os = "linux")]
        assert_eq!((SOCKET_PATH_MOST, last), (107, 80));
    }

    /// The path a test is given is one this system binds, inside the directory it is given.
    #[test]
    fn a_socket_s_scratch_binds() {
        let (scratch, socket) = Scratch::for_socket("testkit-socket", "d.sock");
        assert_eq!(socket, scratch.join("d.sock"));
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    }

    #[test]
    fn a_scratch_is_removed_when_its_test_panics() {
        let seen = std::sync::Mutex::new(None);
        let result = std::panic::catch_unwind(|| {
            let scratch = Scratch::new("testkit-panic");
            scratch.write("f", "x");
            *seen.lock().unwrap() = Some(scratch.path().to_owned());
            panic!("the test fails");
        });
        assert!(result.is_err());
        let path = seen.into_inner().unwrap().unwrap();
        assert!(
            !path.exists(),
            "{} survived a panicking test",
            path.display()
        );
    }

    #[test]
    fn two_scratches_with_one_label_never_share_a_directory() {
        let (a, b) = (Scratch::new("testkit-same"), Scratch::new("testkit-same"));
        assert_ne!(a.path(), b.path());
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "checks the door against the temp dir it stands for"
    )]
    fn a_scratch_lives_directly_in_the_system_temp_dir() {
        let scratch = Scratch::new("testkit-where");
        assert!(scratch.path().is_absolute());
        assert_eq!(
            scratch.path().parent(),
            Some(std::env::temp_dir().as_path())
        );
    }

    #[test]
    fn an_absent_path_is_already_removed() {
        let scratch = Scratch::new("testkit-absent");
        assert!(remove_tree(&scratch.join("never-made")).is_ok());
    }

    /// A leak fails the test: when the directory cannot be removed, the drop panics. Here the
    /// directory is swapped for a regular file, which `remove_dir_all` refuses.
    #[test]
    fn a_directory_that_cannot_be_removed_fails_the_test() {
        let scratch = Scratch::new("testkit-stuck");
        let path = scratch.path().to_owned();
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, "not a directory").unwrap();
        let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(scratch)));
        std::fs::remove_file(&path).unwrap();
        let message = *dropped
            .expect_err("a scratch that was not removed must fail the test")
            .downcast::<String>()
            .unwrap();
        assert!(message.contains("was not removed"), "{message}");
        assert!(
            remove_tree(&path).is_ok(),
            "removing a missing path is success"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_the_test_made_read_only_is_still_removed() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new("testkit-readonly");
        let locked = scratch.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("f"), "x").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let path = scratch.path().to_owned();
        drop(scratch);
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_is_removed_and_its_target_is_left_alone() {
        let outside = Scratch::new("testkit-target");
        let kept = outside.write("keep", "x");
        let scratch = Scratch::new("testkit-link");
        std::os::unix::fs::symlink(outside.path(), scratch.join("link")).unwrap();
        drop(scratch);
        assert_eq!(std::fs::read(&kept).unwrap(), b"x");
    }

    #[test]
    fn a_stale_directory_from_an_earlier_process_is_replaced() {
        let n = NEXT.load(Ordering::Relaxed);
        let stale = temp_root().join(format!("ddf-testkit-stale-{}-{n}", std::process::id()));
        let _ = std::fs::create_dir_all(stale.join("old"));
        // Another test may take `n` first; then this one only checks it got a fresh directory.
        let scratch = Scratch::new("testkit-stale");
        assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
        let _ = remove_tree(&stale);
    }

    /// The holder takes the lock another process's `flock(2)` meets: a try of `LOCK_EX |
    /// LOCK_NB` from a second process is refused while `go` stands and taken once it is gone.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: runs a second process that tries the lock, and reaps the holder"
    )]
    fn a_held_lock_is_refused_to_another_process_until_go_is_removed() {
        let scratch = Scratch::new("testkit-lock");
        let (lock, go) = (scratch.join("x.lock"), scratch.join("go"));
        // exit 0: taken; 3: another holds it
        let try_lock = || {
            std::process::Command::new("python3")
                .args([
                    "-I",
                    "-c",
                    "import fcntl, sys\nf = open(sys.argv[1], 'a')\ntry:\n    fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)\nexcept BlockingIOError:\n    sys.exit(3)\n",
                ])
                .arg(&lock)
                .status()
                .unwrap()
                .code()
        };
        let mut holder = hold_lock(&lock, &go);
        assert!(lock.is_file(), "the lock file was not made");
        assert_eq!(try_lock(), Some(3), "the holder does not hold the lock");
        std::fs::remove_file(&go).unwrap();
        assert!(holder.wait().unwrap().success());
        assert_eq!(try_lock(), Some(0), "the lock outlived its holder");
    }

    #[test]
    fn a_label_that_could_leave_the_temp_dir_is_refused() {
        for label in ["", "../x", "a/b", "a b", ".", "é"] {
            let refused = std::panic::catch_unwind(|| Scratch::new(label)).is_err();
            assert!(refused, "label {label:?} was accepted");
        }
    }
}
