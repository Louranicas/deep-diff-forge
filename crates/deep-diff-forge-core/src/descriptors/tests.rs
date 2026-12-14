use super::{BOUNDS, Bounds, EVERY, Uncertain, inheritable, inheritable_from, restart, testing};
use nix::fcntl::OFlag;
use std::ffi::{CString, OsString};
use std::os::fd::{AsRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A record with `flags` as its flags line.
fn record(flags: &str) -> Vec<u8> {
    format!("pos:\t0\n{flags}\nmnt_id:\t15\nino:\t42\n").into_bytes()
}
/// [`inheritable_from`] over `names` with `records(number)` as each record, under `bounds`, the
/// clock standing still.
fn reading(
    names: &[&str],
    records: impl Fn(RawFd) -> std::io::Result<Vec<u8>>,
    bounds: &Bounds,
) -> Result<Vec<RawFd>, Uncertain> {
    inheritable_from(
        names.iter().map(|name| Ok(name.as_bytes().to_vec())),
        |number, _| records(number),
        bounds,
        &mut || Duration::ZERO,
    )
}

/// Item 1: a name that is not a decimal descriptor number, or does not fit one, or is listed
/// twice, refuses; `.` and `..` are not names of descriptors.
#[test]
fn a_name_that_is_not_a_descriptor_number_refuses() {
    let any = |_| Ok(record("flags:\t02"));
    assert_eq!(reading(&[".", "..", "0", "3"], any, &BOUNDS), Ok(vec![3]));
    for bad in [
        "",
        "x",
        "3x",
        "-3",
        "+3",
        " 3",
        "3 ",
        "0x3",
        "\u{663}",
        "2147483648",
        "99999999999999",
    ] {
        assert_eq!(
            reading(&["0", bad], any, &BOUNDS),
            Err(Uncertain::Name),
            "the name {bad:?}"
        );
    }
    assert_eq!(
        reading(&["0", "2147483647"], any, &BOUNDS),
        Ok(vec![2_147_483_647]),
        "the largest descriptor number"
    );
    assert_eq!(
        reading(&["3", "4", "3"], any, &BOUNDS),
        Err(Uncertain::Name),
        "a name listed twice"
    );
}

/// Item 1 and D5: exactly one `flags:` field of octal digits fitting the flag type; none, two,
/// a malformed one or one too large refuses.
#[test]
fn exactly_one_well_formed_flags_field_is_accepted() {
    let with = |text: String| move |_| Ok(text.clone().into_bytes());
    for good in ["flags:\t02", "flags: 0", "flags:\t017777777777"] {
        assert!(
            reading(&["3"], with(format!("pos:\t0\n{good}\n")), &BOUNDS).is_ok(),
            "{good:?}"
        );
    }
    for bad in [
        "pos:\t0\nmnt_id:\t15\n",
        "",
        "flags:\t02\nflags:\t02\n",
        "flags:\t02\nflags:\t02000002\n",
        "flags:\n",
        "flags:\t\n",
        "flags:\t08\n",
        "flags:\t0x10\n",
        "flags:\t-1\n",
        "flags:\t01 2\n",
        "flags:\t02 \n",
        "flags:\t020000000000\n",
        "flags:\t77777777777777777777777\n",
        "flags:\t\u{0662}\n",
        " flags:\t02\n",
    ] {
        assert_eq!(
            reading(&["3"], with(bad.to_owned()), &BOUNDS),
            Err(Uncertain::Flags),
            "the record {bad:?}"
        );
    }
    let not_text = |_| Ok(b"flags:\t02\n\xff\n".to_vec());
    assert_eq!(reading(&["3"], not_text, &BOUNDS), Err(Uncertain::Flags));
}

/// Item 1 and D5: the typed `O_CLOEXEC` decides. Its value is pinned for the two release targets
/// (`x86_64` and `aarch64` Linux); a descriptor with it set is not returned, one without it is,
/// whatever else its flags hold. Descriptors 0, 1 and 2 are never read.
#[test]
fn the_typed_close_on_exec_bit_alone_decides() {
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    assert_eq!(OFlag::O_CLOEXEC.bits(), 0o2_000_000, "O_CLOEXEC's value");
    let cloexec = OFlag::O_CLOEXEC.bits();
    let flags = |number: RawFd| -> String {
        match number {
            3 => format!("flags:\t{:o}", cloexec | 0o2),
            4 => "flags:\t02".into(),
            5 => format!("flags:\t{:o}", cloexec | 0o100_000 | 0o4000),
            6 => "flags:\t0100001".into(),
            _ => "flags:\t0".into(),
        }
    };
    assert_eq!(
        reading(
            &["0", "1", "2", "3", "4", "5", "6", "7"],
            |number| Ok(record(&flags(number))),
            &BOUNDS
        ),
        Ok(vec![4, 6, 7])
    );
    let only_above_two = |number: RawFd| {
        assert!(number > 2, "the record of {number} was read");
        Ok(record("flags:\t02000000"))
    };
    assert_eq!(
        reading(&["0", "1", "2", "3"], only_above_two, &BOUNDS),
        Ok(vec![])
    );
}

/// Item 1, D4 and Vesper's addition 5: an entry error, or any error opening or reading a record (a
/// vanished descriptor's `ENOENT` among them), refuses; it is never absence, and it is not read
/// again (a record that would succeed the second time does not save the reading).
#[test]
fn an_entry_or_record_error_refuses_and_is_not_read_again() {
    let entries = vec![
        Ok(b"3".to_vec()),
        Err(std::io::Error::other("an entry error")),
        Ok(b"4".to_vec()),
    ];
    assert_eq!(
        inheritable_from(
            entries,
            |_, _| Ok(record("flags:\t02")),
            &BOUNDS,
            &mut || Duration::ZERO
        ),
        Err(Uncertain::Entry),
        "an entry error was returned as absence"
    );
    for kind in [
        std::io::ErrorKind::NotFound,
        std::io::ErrorKind::PermissionDenied,
        std::io::ErrorKind::Interrupted,
        std::io::ErrorKind::Other,
    ] {
        let tries = std::cell::Cell::new(0);
        let flaky = |number: RawFd| {
            if number == 4 {
                tries.set(tries.get() + 1);
                if tries.get() == 1 {
                    return Err(std::io::Error::from(kind));
                }
            }
            Ok(record("flags:\t02"))
        };
        assert_eq!(
            reading(&["3", "4", "5"], flaky, &BOUNDS),
            Err(Uncertain::Record),
            "an fdinfo error ({kind:?}) was returned as absence"
        );
        assert_eq!(
            tries.get(),
            1,
            "the record of 4 was read again after {kind:?}"
        );
    }
}

/// Item 1 and Vesper's addition 2: more entries, more bytes in one record or in all, or more time
/// than the bounds allow refuses; at each bound the reading completes; no arithmetic overflows.
#[test]
fn every_bound_refuses_when_exceeded_and_never_returns_part() {
    let bounds = Bounds {
        entries: 4,
        record_bytes: 32,
        total_bytes: 64,
        time: Duration::from_secs(1),
    };
    let small = |_| Ok(b"flags:\t02\n".to_vec());
    assert_eq!(
        reading(&[".", "..", "3", "4"], small, &bounds),
        Ok(vec![3, 4])
    );
    assert_eq!(
        reading(&[".", "..", "3", "4", "5"], small, &bounds),
        Err(Uncertain::Bound),
        "an entry over the bound"
    );
    let sized = |size: usize| {
        move |_| {
            let mut bytes = b"flags:\t02\n".to_vec();
            bytes.resize(size, b'#');
            Ok(bytes)
        }
    };
    assert_eq!(reading(&["3"], sized(32), &bounds), Ok(vec![3]));
    assert_eq!(
        reading(&["3"], sized(33), &bounds),
        Err(Uncertain::Bound),
        "a record over the bound"
    );
    assert_eq!(reading(&["3", "4"], sized(32), &bounds), Ok(vec![3, 4]));
    let five = Bounds {
        entries: 5,
        ..bounds
    };
    assert_eq!(
        reading(&["3", "4", "5"], sized(32), &five),
        Err(Uncertain::Bound),
        "all records over the bound"
    );
    let mut clock = Duration::ZERO;
    let late = inheritable_from(
        ["3", "4"].iter().map(|name| Ok(name.as_bytes().to_vec())),
        |_, _| Ok(record("flags:\t02")),
        &bounds,
        &mut || {
            clock += Duration::from_millis(600);
            clock
        },
    );
    assert_eq!(late, Err(Uncertain::Bound), "a reading past its time");
    let huge = Bounds {
        entries: usize::MAX,
        record_bytes: usize::MAX,
        total_bytes: usize::MAX,
        time: Duration::MAX,
    };
    assert_eq!(
        reading(&["3"], sized(32), &huge),
        Ok(vec![3]),
        "no overflow"
    );
}

/// Item 1 and Vesper's addition 6: the error model names no descriptor number, target, identity
/// or kind.
#[test]
fn the_errors_name_no_descriptor() {
    for kind in EVERY {
        for shown in [format!("{kind:?}"), kind.to_string()] {
            assert!(!shown.bytes().any(|b| b.is_ascii_digit()), "{shown}");
            for word in ["pipe", "socket", "anon_inode", "/", "inode"] {
                assert!(!shown.contains(word), "{shown}: {word}");
            }
        }
    }
}

// ---- this process's own table, in a clean re-run ----

/// The variable that marks a test's clean re-run: its value is the test's name.
const RERUN: &str = "DDF_GDOOR_CORE_RERUN";
/// Where the re-run writes its name when its body ran to the end.
const MARK: &str = "DDF_GDOOR_CORE_MARK";
/// Where the re-started half of a seam member writes what its own reading found.
const HALF_OUT: &str = "DDF_GDOOR_CORE_HALF_OUT";

/// A scratch path for one file of this test process.
#[expect(
    clippy::disallowed_methods,
    reason = "test: a one-file scratch path in the test's TMPDIR"
)]
fn scratch(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ddf-gdoor-core-{}-{name}", std::process::id()))
}
/// `bytes` as a C string.
fn c(bytes: impl Into<Vec<u8>>) -> CString {
    CString::new(bytes).unwrap()
}
/// This process's environment with `set` in place of any variable of the same name.
fn environment(set: &[(&str, OsString)]) -> Vec<CString> {
    let mut vars: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(key, _)| set.iter().all(|(name, _)| key != name))
        .collect();
    vars.extend(
        set.iter()
            .map(|(key, value)| ((*key).into(), value.clone())),
    );
    vars.into_iter()
        .map(|(key, value)| {
            let mut pair = key.into_vec();
            pair.push(b'=');
            pair.extend(value.into_vec());
            c(pair)
        })
        .collect()
}
/// The test `name` of this binary run alone, its output into `log`, through `/bin/sh` (which
/// opens only the log, on 1 and 2).
fn alone(name: &str, log: &Path) -> Vec<CString> {
    let exe = std::env::current_exe().unwrap();
    vec![
        c("sh"),
        c("-c"),
        c("exec \"$@\" > \"$0\" 2>&1"),
        c(log.as_os_str().to_owned().into_vec()),
        c(exe.into_os_string().into_vec()),
        c(name),
        c("--exact"),
        c("--nocapture"),
        c("--test-threads=1"),
    ]
}
/// Every descriptor above 2 this process lists, whatever its flags.
fn listed() -> Vec<RawFd> {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .map(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_str()
                .unwrap()
                .parse()
                .unwrap()
        })
        .filter(|descriptor| *descriptor > 2)
        .collect()
}
/// `true` in the clean re-run of the test `name`, where its body runs and ends with [`ran`];
/// otherwise run it again, alone, through [`restart`] with a close action for every descriptor
/// above 2 this process lists (a superset of the inheritable ones), panic unless it exited 0
/// after [`ran`], and `false`: the caller returns. The marker is loop-proof: a re-run never
/// re-runs.
#[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
fn clean(name: &str) -> bool {
    if let Some(running) = std::env::var_os(RERUN) {
        assert_eq!(running, name, "the re-run of another test reached this one");
        return true;
    }
    let mark = scratch(&format!("{}.mark", name.replace("::", "-")));
    let log = scratch(&format!("{}.log", name.replace("::", "-")));
    let code = restart(
        &listed(),
        Path::new("/bin/sh"),
        &alone(name, &log),
        &environment(&[(RERUN, name.into()), (MARK, mark.clone().into())]),
    )
    .unwrap();
    let marked = std::fs::read_to_string(&mark);
    let words = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&mark);
    let _ = std::fs::remove_file(&log);
    assert_eq!(code, 0, "the clean re-run of {name}:\n{words}");
    assert_eq!(
        marked.ok().as_deref(),
        Some(name),
        "the clean re-run of {name} did not run to its end:\n{words}"
    );
    false
}
/// The end of a clean re-run's body.
#[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
fn ran() {
    let name = std::env::var(RERUN).unwrap();
    std::fs::write(std::env::var_os(MARK).unwrap(), name).unwrap();
}
/// An inheritable pipe (nix's `pipe`: no close-on-exec), both ends.
fn inheritable_pipe() -> (OwnedFd, OwnedFd) {
    nix::unistd::pipe().unwrap()
}

/// Items 1 and 4 and D5, on this process's own table: a clean process reads none; a close-on-exec
/// pipe is not returned; an inheritable pipe and an inheritable file are returned, number for
/// number; the next reading after each fault is that fault, the one after it reads again.
#[test]
fn this_process_s_own_table_is_read_completely() {
    const NAME: &str = "descriptors::tests::this_process_s_own_table_is_read_completely";
    if !clean(NAME) {
        return;
    }
    assert_eq!(inheritable(), Ok(vec![]), "a clean re-run");
    let (cloexec_read, cloexec_write) = std::io::pipe().unwrap();
    assert_eq!(
        inheritable(),
        Ok(vec![]),
        "a close-on-exec pipe was returned"
    );
    let path = scratch("canary");
    std::fs::write(&path, "canary").unwrap();
    let (read, write) = inheritable_pipe();
    let file = nix::fcntl::open(&path, OFlag::O_RDONLY, nix::sys::stat::Mode::empty()).unwrap();
    let mut expected = vec![read.as_raw_fd(), write.as_raw_fd(), file.as_raw_fd()];
    expected.sort_unstable();
    let mut found = inheritable().unwrap();
    found.sort_unstable();
    assert_eq!(found, expected, "the inheritable pipe and file");
    for kind in EVERY {
        testing::give_fault(kind);
        assert_eq!(inheritable(), Err(kind), "the fault {kind:?}");
    }
    drop((read, write, file));
    let _ = std::fs::remove_file(&path);
    assert_eq!(inheritable(), Ok(vec![]), "after the close");
    drop((cloexec_read, cloexec_write));
    ran();
}

/// The re-started half of the seam members: run by [`restart`] with `HALF_OUT` set, it writes
/// what its own complete reading found (the numbers, or the error). Run by the harness alone it
/// does nothing.
#[test]
#[expect(clippy::disallowed_methods, reason = "test: reads where to write")]
fn the_restarted_half() {
    let Some(out) = std::env::var_os(HALF_OUT) else {
        return;
    };
    let words = match inheritable() {
        Ok(found) => format!("{found:?}"),
        Err(uncertain) => format!("{uncertain:?}"),
    };
    std::fs::write(out, words).unwrap();
}

/// Item 6 (a deterministic seam between the plan and the spawn): a restart plans its close
/// actions from a reading of two inheritable pipes, then, before its spawn, a step (a) makes a new
/// inheritable pipe, (b) reuses a planned number for another inheritable pipe, (c) closes a
/// planned number, or (d) does nothing. The restarted program's own complete reading finds the
/// new pipe's two descriptors in (a) (caught, never admitted), and none in (b), (c) and (d): the
/// close action closes a reused number whatever it names, and a closed one is no error.
#[test]
fn a_change_between_the_plan_and_the_spawn_is_closed_or_caught() {
    use std::cell::RefCell;
    use std::rc::Rc;
    const NAME: &str =
        "descriptors::tests::a_change_between_the_plan_and_the_spawn_is_closed_or_caught";
    const HALF: &str = "descriptors::tests::the_restarted_half";
    if !clean(NAME) {
        return;
    }
    for case in ["made", "reused", "closed", "none"] {
        let (a_read, a_write) = inheritable_pipe();
        let (b_read, b_write) = inheritable_pipe();
        let plan = inheritable().unwrap();
        let mut sorted = plan.clone();
        sorted.sort_unstable();
        let mut planned = vec![
            a_read.as_raw_fd(),
            a_write.as_raw_fd(),
            b_read.as_raw_fd(),
            b_write.as_raw_fd(),
        ];
        planned.sort_unstable();
        assert_eq!(sorted, planned, "{case}: the plan");
        let kept: Rc<RefCell<Vec<OwnedFd>>> = Rc::new(RefCell::new(Vec::new()));
        let made = Rc::new(RefCell::new(Vec::<RawFd>::new()));
        let mut a = Some((a_read, a_write));
        let mut b = Some((b_read, b_write));
        match case {
            "made" => {
                let (kept, made) = (kept.clone(), made.clone());
                testing::give_between(move || {
                    let (r, w) = inheritable_pipe();
                    made.borrow_mut().extend([r.as_raw_fd(), w.as_raw_fd()]);
                    kept.borrow_mut().extend([r, w]);
                });
            }
            "reused" => {
                let (mut b_read, b_write) = b.take().unwrap();
                let kept = kept.clone();
                testing::give_between(move || {
                    let (other, other_write) = inheritable_pipe();
                    // `dup2` puts another pipe under b's read number, open across `exec`; the
                    // other pipe's own numbers are closed again, so only the reused one holds it.
                    nix::unistd::dup2(&other, &mut b_read).unwrap();
                    drop((other, other_write));
                    kept.borrow_mut().extend([b_read, b_write]);
                });
            }
            "closed" => {
                let a_pair = a.take().unwrap();
                testing::give_between(move || drop(a_pair));
            }
            _ => {}
        }
        let out = scratch(&format!("half-{case}"));
        let log = scratch(&format!("half-{case}.log"));
        let _ = std::fs::remove_file(&out);
        let code = restart(
            &plan,
            Path::new("/bin/sh"),
            &alone(HALF, &log),
            &environment(&[(HALF_OUT, out.clone().into()), (RERUN, HALF.into())]),
        );
        let words = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(code.ok(), Some(0), "{case}: the half:\n{words}");
        let seen = std::fs::read_to_string(&out).unwrap_or_else(|e| panic!("{case}: {e}\n{words}"));
        // The kept descriptors (the step's) keep their numbers; the restarted half's own are close-on-exec.
        let mut made = made.borrow().clone();
        made.sort_unstable();
        let expected = if case == "made" {
            format!("{made:?}")
        } else {
            "[]".to_owned()
        };
        if case == "made" {
            assert_ne!(made, Vec::<RawFd>::new(), "made: the step made nothing");
        }
        assert_eq!(
            seen, expected,
            "{case}: what the restarted half's reading found"
        );
        drop((a, b, kept));
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&log);
    }
    ran();
}

/// Item 5: a close action that cannot be added (a number out of range) and a spawn that fails
/// are errors, and nothing is started.
#[test]
fn a_close_action_or_spawn_failure_is_an_error() {
    let args = [c("x")];
    for bad in [-1, RawFd::MAX] {
        assert!(
            restart(&[bad], Path::new("/bin/true"), &args, &[]).is_err(),
            "the close action for {bad}"
        );
    }
    let missing = restart(&[], Path::new("/nonexistent/ddf-gdoor"), &args, &[]);
    assert_eq!(
        missing.map_err(|e| e.kind()),
        Err(std::io::ErrorKind::NotFound),
        "a program that does not exist"
    );
    assert_eq!(
        restart(&[], Path::new("/bin/true"), &args, &[]).ok(),
        Some(0)
    );
    assert_eq!(
        restart(&[], Path::new("/bin/false"), &args, &[]).ok(),
        Some(1)
    );
}
