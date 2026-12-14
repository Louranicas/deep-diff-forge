use super::{
    BOUNDS, Bounds, EVERY, Mode, Uncertain, inheritable, inheritable_from, reserve, reserved,
    restart, testing,
};
use nix::fcntl::OFlag;
use std::ffi::{CString, OsString};
use std::os::fd::{AsRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::OsStringExt as _;
use std::path::Path;
use std::time::Duration;

/// A record with `flags` as its flags line.
fn record(flags: &str) -> Vec<u8> {
    format!("pos:\t0\n{flags}\nmnt_id:\t15\nino:\t42\n").into_bytes()
}
/// [`inheritable_from`] in [`Mode::EntryStrict`] over `names` with `records(number)` as each
/// record, under `bounds`, the clock standing still, no held descriptor named (the members of
/// the self-evidence check name theirs).
fn reading(
    names: &[&str],
    records: impl Fn(RawFd) -> std::io::Result<Vec<u8>>,
    bounds: &Bounds,
) -> Result<Vec<RawFd>, Uncertain> {
    reading_in(Mode::EntryStrict, names, records, bounds)
}
/// [`reading`] in `mode`.
fn reading_in(
    mode: Mode,
    names: &[&str],
    records: impl Fn(RawFd) -> std::io::Result<Vec<u8>>,
    bounds: &Bounds,
) -> Result<Vec<RawFd>, Uncertain> {
    inheritable_from(
        mode,
        &[],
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
            Mode::EntryStrict,
            &[],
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
        Mode::EntryStrict,
        &[],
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

/// Lane GDOOR ruling 1, N1 (the reviewer's note; Vesper's answer 2, section 2, item 4): the
/// record phase's own time check, through the reading's clock seam: the clock stays within the
/// bound through the final name and passes it only once a record has been read; the reading is
/// [`Uncertain::Bound`], never the list.
#[test]
fn the_time_bound_is_checked_after_a_record_is_read() {
    let read = std::rc::Rc::new(std::cell::Cell::new(false));
    let records_read = read.clone();
    let bounds = Bounds {
        time: Duration::from_secs(1),
        ..BOUNDS
    };
    for mode in [Mode::EntryStrict, Mode::ConcurrentSpawn] {
        read.set(false);
        let records_read = records_read.clone();
        let found = inheritable_from(
            mode,
            &[],
            ["3"].iter().map(|name| Ok(name.as_bytes().to_vec())),
            |_, _| {
                records_read.set(true);
                Ok(record("flags:\t02"))
            },
            &bounds,
            &mut || {
                if read.get() {
                    Duration::from_millis(1001)
                } else {
                    Duration::ZERO
                }
            },
        );
        assert!(read.get(), "{mode:?}: no record was read");
        assert_eq!(
            found,
            Err(Uncertain::Bound),
            "{mode:?}: the time bound passed after a record was read"
        );
    }
}

/// Lane GDOOR ruling 1, M1 (Vesper's answer 2, section 1b), on given tables: every held number
/// must be listed, 0 to 2 included; a listing without one, or an empty one, is
/// [`Uncertain::Entry`] in both modes; with all of them listed the reading goes on and returns an
/// inheritable control, never a held number.
#[test]
fn every_held_number_must_be_listed_also_below_3() {
    let records = |number: RawFd| {
        Ok(record(if number == 9 {
            "flags:\t02"
        } else {
            "flags:\t02000002"
        }))
    };
    let held = [0, 5, 6];
    let read = |mode: Mode, names: &[&str]| {
        inheritable_from(
            mode,
            &held,
            names.iter().map(|name| Ok(name.as_bytes().to_vec())),
            |number, _| records(number),
            &BOUNDS,
            &mut || Duration::ZERO,
        )
    };
    for mode in [Mode::EntryStrict, Mode::ConcurrentSpawn] {
        assert_eq!(
            read(mode, &[".", "..", "0", "1", "2", "5", "6", "9"]),
            Ok(vec![9]),
            "{mode:?}: every held number listed"
        );
        for names in [
            &[][..],
            &[".", ".."][..],
            &[".", "..", "1", "2", "5", "6", "9"][..],
            &[".", "..", "0", "1", "2", "6", "9"][..],
            &[".", "..", "0", "1", "2", "5", "9"][..],
        ] {
            assert_eq!(
                read(mode, names),
                Err(Uncertain::Entry),
                "{mode:?}: the listing {names:?} lacks a held number"
            );
        }
    }
}

// ---- this process's own table, in a clean re-run ----

/// The variable that marks a test's clean re-run: its value is the test's name.
const RERUN: &str = "DDF_GDOOR_CORE_RERUN";
/// What the re-started half of a seam member must find: its own reading, as `{:?}` prints it.
const HALF_EXPECTS: &str = "DDF_GDOOR_CORE_HALF_EXPECTS";
/// The exit status of a re-run whose body ran to its end: the harness's own are 0 (also when no
/// test was run) and 101.
const RAN: i32 = 42;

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
/// The arguments that run the test `name` of this binary alone.
fn alone(name: &str) -> Vec<CString> {
    let exe = std::env::current_exe().unwrap();
    vec![
        c(exe.into_os_string().into_vec()),
        c(name),
        c("--exact"),
        c("--quiet"),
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
/// above 2 this process lists (a superset of the inheritable ones), panic unless its body ran to
/// its end, and `false`: the caller returns. The marker is loop-proof: a re-run never re-runs.
#[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
fn clean(name: &str) -> bool {
    if let Some(running) = std::env::var_os(RERUN) {
        assert_eq!(running, name, "the re-run of another test reached this one");
        return true;
    }
    let exe = std::env::current_exe().unwrap();
    let code = restart(
        &listed(),
        &exe,
        &alone(name),
        &environment(&[(RERUN, name.into())]),
    )
    .unwrap();
    assert_eq!(
        code, RAN,
        "the clean re-run of {name} (its words are above)"
    );
    false
}
/// The end of a clean re-run's body: the process ends with [`RAN`].
fn ran() -> ! {
    std::process::exit(RAN)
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
    assert_eq!(inheritable(Mode::EntryStrict), Ok(vec![]), "a clean re-run");
    let (cloexec_read, cloexec_write) = std::io::pipe().unwrap();
    assert_eq!(
        inheritable(Mode::EntryStrict),
        Ok(vec![]),
        "a close-on-exec pipe was returned"
    );
    let (read, write) = inheritable_pipe();
    let file =
        nix::fcntl::open("/dev/null", OFlag::O_RDONLY, nix::sys::stat::Mode::empty()).unwrap();
    let mut expected = vec![read.as_raw_fd(), write.as_raw_fd(), file.as_raw_fd()];
    expected.sort_unstable();
    let mut found = inheritable(Mode::EntryStrict).unwrap();
    found.sort_unstable();
    assert_eq!(found, expected, "the inheritable pipe and file");
    for kind in EVERY {
        testing::give_fault(kind);
        assert_eq!(
            inheritable(Mode::EntryStrict),
            Err(kind),
            "the fault {kind:?}"
        );
    }
    drop((read, write, file));
    assert_eq!(
        inheritable(Mode::EntryStrict),
        Ok(vec![]),
        "after the close"
    );
    drop((cloexec_read, cloexec_write));
    ran();
}

/// The re-started half of the seam members: run by [`restart`] with `HALF_EXPECTS` set, its own
/// complete reading must find what that names; it ends with [`RAN`]. Run by the harness alone it
/// does nothing.
#[test]
#[expect(clippy::disallowed_methods, reason = "test: reads what it must find")]
fn the_restarted_half() {
    let Some(expects) = std::env::var_os(HALF_EXPECTS) else {
        return;
    };
    let found = match inheritable(Mode::EntryStrict) {
        Ok(found) => format!("{found:?}"),
        Err(uncertain) => format!("{uncertain:?}"),
    };
    assert_eq!(
        Some(found.as_str()),
        expects.to_str(),
        "what the restarted half's own reading found"
    );
    ran();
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
        let plan = inheritable(Mode::EntryStrict).unwrap();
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
        // The step's pipe takes the two lowest free numbers: the ones a probe pipe takes now.
        let expected = if case == "made" {
            let (probe_read, probe_write) = inheritable_pipe();
            let mut numbers = vec![probe_read.as_raw_fd(), probe_write.as_raw_fd()];
            numbers.sort_unstable();
            format!("{numbers:?}")
        } else {
            "[]".to_owned()
        };
        let exe = std::env::current_exe().unwrap();
        let code = restart(
            &plan,
            &exe,
            &alone(HALF),
            &environment(&[
                (HALF_EXPECTS, expected.clone().into()),
                (RERUN, HALF.into()),
            ]),
        );
        assert_eq!(
            code.ok(),
            Some(RAN),
            "{case}: the restarted half must find {expected} (its words are above)"
        );
        if case == "made" {
            let mut made = made.borrow().clone();
            made.sort_unstable();
            assert_eq!(format!("{made:?}"), expected, "made: the step's pipe");
        }
        drop((a, b, kept));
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

/// A reserved marker (lane GDOOR, KI-457; Vesper's answer 0, item 5: the marker is removed from
/// every child) is listed once however often it is reserved.
#[test]
fn a_reserved_marker_is_listed_once() {
    reserve("DDF_GDOOR_CORE_MARKER");
    reserve("DDF_GDOOR_CORE_MARKER");
    assert_eq!(
        reserved()
            .iter()
            .filter(|name| **name == "DDF_GDOOR_CORE_MARKER")
            .count(),
        1
    );
}

/// The reading decides by the typed constant (Vesper's answer 0, G1): the module's code names
/// `OFlag::O_CLOEXEC` where it decides and spells the bit as no number, in octal, decimal or
/// hexadecimal (the pin of its value is this file's, on two architectures).
#[test]
fn the_reading_names_the_typed_constant_and_no_number_for_it() {
    let code = include_str!("../descriptors.rs");
    assert!(
        code.contains("flags(&bytes)?.contains(OFlag::O_CLOEXEC)"),
        "the decision does not name the typed constant"
    );
    let spelled: String = code.chars().filter(|c| *c != '_').collect();
    for number in ["0o2000000", "02000000", "524288", "0x80000"] {
        assert!(!spelled.contains(number), "the bit is spelled as {number}");
    }
}

// ---- the two modes (Vesper's answer 1 on lane PDOOR's question, sections 1 and 3) ----

/// An `io::Error` with the raw `errno`.
fn errno(code: i32) -> std::io::Error {
    std::io::Error::from_raw_os_error(code)
}

/// Section 1, on given tables: `ENOENT` for a listed number's record omits that number in
/// [`Mode::ConcurrentSpawn`] only, and the reading goes on to the next one; in
/// [`Mode::EntryStrict`] it is [`Uncertain::Record`]. Every other error is
/// [`Uncertain::Record`] in both modes, an error kind without an `errno` and an `errno` that
/// only resembles absence among them; no record is read again.
#[test]
fn enoent_omits_a_number_only_at_a_concurrent_boundary() {
    use nix::libc::{EACCES, EBADF, EINTR, EIO, ENOENT, ENOTDIR};
    let lost = |code: Option<i32>| {
        let tries = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = tries.clone();
        let records = move |number: RawFd| {
            if number == 4 {
                counted.set(counted.get() + 1);
                return Err(code.map_or_else(|| std::io::Error::other("no errno"), errno));
            }
            Ok(record("flags:\t02"))
        };
        (tries, records)
    };
    let (tries, records) = lost(Some(ENOENT));
    testing::take_omitted();
    assert_eq!(
        reading_in(Mode::ConcurrentSpawn, &["3", "4", "5"], records, &BOUNDS),
        Ok(vec![3, 5]),
        "ENOENT in the concurrent mode"
    );
    assert_eq!(
        (tries.get(), testing::take_omitted()),
        (1, 1),
        "ENOENT: read once, omitted once"
    );
    let (tries, records) = lost(Some(ENOENT));
    assert_eq!(
        reading_in(Mode::EntryStrict, &["3", "4", "5"], records, &BOUNDS),
        Err(Uncertain::Record),
        "ENOENT in the strict mode"
    );
    assert_eq!(
        (tries.get(), testing::take_omitted()),
        (1, 0),
        "strict ENOENT: read once"
    );
    for code in [
        Some(EACCES),
        Some(EIO),
        Some(EINTR),
        Some(EBADF),
        Some(ENOTDIR),
        None,
    ] {
        for mode in [Mode::ConcurrentSpawn, Mode::EntryStrict] {
            let (tries, records) = lost(code);
            assert_eq!(
                reading_in(mode, &["3", "4", "5"], records, &BOUNDS),
                Err(Uncertain::Record),
                "{code:?} in {mode:?} was returned as absence"
            );
            assert_eq!(tries.get(), 1, "{code:?} in {mode:?}: read again");
        }
    }
    let not_found_kind = |number: RawFd| {
        if number == 4 {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        }
        Ok(record("flags:\t02"))
    };
    assert_eq!(
        reading_in(Mode::ConcurrentSpawn, &["3", "4"], not_found_kind, &BOUNDS),
        Err(Uncertain::Record),
        "a NotFound kind without ENOENT"
    );
    assert_eq!(testing::take_omitted(), 0, "nothing else was omitted");
}

/// Section 3, the deterministic seams on this process's own table (a clean re-run): a listed
/// close-on-exec descriptor closed after the listing (`ENOENT` at its record's open) and one
/// closed after its record was opened (`ENOENT` at its read) are omitted in
/// [`Mode::ConcurrentSpawn`], which still finds the stable inheritable control, and refuse in
/// [`Mode::EntryStrict`] (the strict-mode member: each vanished-record point); a listed number
/// reused after the listing for an inheritable descriptor is read as that descriptor in both
/// modes; a real error other than `ENOENT` at the first record's open (`ENOTDIR`) or read
/// (`EISDIR`) refuses in both.
#[test]
fn a_record_lost_after_the_listing_is_omitted_only_in_the_concurrent_mode() {
    use std::cell::RefCell;
    use std::rc::Rc;
    const NAME: &str = "descriptors::tests::a_record_lost_after_the_listing_is_omitted_only_in_the_concurrent_mode";
    if !clean(NAME) {
        return;
    }
    let (control_read, control_write) = inheritable_pipe();
    let mut control = vec![control_read.as_raw_fd(), control_write.as_raw_fd()];
    control.sort_unstable();
    let sorted = |found: Result<Vec<RawFd>, Uncertain>| {
        found.map(|mut found| {
            found.sort_unstable();
            found
        })
    };
    for at_read in [false, true] {
        for mode in [Mode::ConcurrentSpawn, Mode::EntryStrict] {
            let case = format!(
                "lost at its {}, {mode:?}",
                if at_read { "read" } else { "open" }
            );
            let (lost_read, lost_write) = std::io::pipe().unwrap();
            let target = lost_read.as_raw_fd();
            let held: Rc<RefCell<Option<std::io::PipeReader>>> =
                Rc::new(RefCell::new(Some(lost_read)));
            let closed = Rc::new(std::cell::Cell::new(false));
            let (step_held, step_closed) = (held.clone(), closed.clone());
            testing::give_step(move |point| {
                let now = if at_read {
                    point == Some(target)
                } else {
                    point.is_none()
                };
                if now {
                    drop(step_held.borrow_mut().take());
                    step_closed.set(true);
                }
            });
            testing::take_omitted();
            let found = sorted(inheritable(mode));
            assert!(
                closed.get(),
                "{case}: the step did not close the descriptor"
            );
            match mode {
                Mode::ConcurrentSpawn => {
                    assert_eq!(found, Ok(control.clone()), "{case}");
                    assert_eq!(testing::take_omitted(), 1, "{case}: omitted");
                }
                Mode::EntryStrict => {
                    assert_eq!(found, Err(Uncertain::Record), "{case}");
                    assert_eq!(testing::take_omitted(), 0, "{case}: omitted");
                }
            }
            drop((held, lost_write));
        }
    }
    for mode in [Mode::ConcurrentSpawn, Mode::EntryStrict] {
        let (reused, reused_write) = nix::unistd::pipe2(OFlag::O_CLOEXEC).unwrap();
        let number = reused.as_raw_fd();
        let slot = Rc::new(RefCell::new(None));
        let step_slot = slot.clone();
        let mut target = Some(reused);
        testing::give_step(move |point| {
            if point.is_none() {
                // `dup2` puts another, inheritable pipe, made after the listing, under the listed
                // close-on-exec number; the other pipe's own numbers are closed again.
                let mut reused = target.take().unwrap();
                let (other, other_write) = inheritable_pipe();
                nix::unistd::dup2(&other, &mut reused).unwrap();
                drop((other, other_write));
                *step_slot.borrow_mut() = Some(reused);
            }
        });
        let mut expected = control.clone();
        expected.push(number);
        expected.sort_unstable();
        assert_eq!(sorted(inheritable(mode)), Ok(expected), "reused, {mode:?}");
        drop((slot, reused_write));
    }
    for point in [testing::Point::Open, testing::Point::Read] {
        for mode in [Mode::ConcurrentSpawn, Mode::EntryStrict] {
            testing::give_other_error(point);
            assert_eq!(
                inheritable(mode),
                Err(Uncertain::Record),
                "a real error other than ENOENT at the {point:?}, {mode:?}"
            );
        }
    }
    assert_eq!(
        sorted(inheritable(Mode::EntryStrict)),
        Ok(control.clone()),
        "after the seams"
    );
    drop((control_read, control_write));
    ran();
}

/// What one churn member does: in its clean re-run, beside a stable inheritable pipe, `churn`
/// runs on another thread (or nothing does) while this thread makes concurrent readings; every
/// reading completes and finds exactly the stable pipe. Returns the readings made and the
/// numbers omitted (`ENOENT`).
#[expect(
    clippy::disallowed_methods,
    reason = "test: bounds the churn by the clock"
)]
fn readings_beside(churn: Option<fn(&std::sync::atomic::AtomicBool)>) -> (usize, usize) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (control_read, control_write) = inheritable_pipe();
    let mut control = vec![control_read.as_raw_fd(), control_write.as_raw_fd()];
    control.sort_unstable();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let worker = churn.map(|churn| {
        let stop = stop.clone();
        std::thread::spawn(move || churn(&stop))
    });
    testing::take_omitted();
    let start = std::time::Instant::now();
    let mut readings = 0usize;
    let mut omitted = 0usize;
    while readings < 400
        || (churn.is_some() && omitted == 0 && start.elapsed() < Duration::from_secs(20))
    {
        let mut found = inheritable(Mode::ConcurrentSpawn)
            .unwrap_or_else(|uncertain| panic!("reading {readings} refused: {uncertain:?}"));
        found.sort_unstable();
        assert_eq!(
            found, control,
            "reading {readings} did not find exactly the stable control"
        );
        readings += 1;
        omitted += testing::take_omitted();
    }
    stop.store(true, Ordering::Relaxed);
    if let Some(worker) = worker {
        worker.join().unwrap();
    }
    drop((control_read, control_write));
    (readings, omitted)
}

/// Section 3: under a thread that makes and closes close-on-exec pipes, no concurrent reading
/// refuses, every one finds the stable control, and at least one number was omitted (the churn
/// reached the reading).
#[test]
fn concurrent_readings_beside_pipe_churn_find_the_control() {
    if !clean("descriptors::tests::concurrent_readings_beside_pipe_churn_find_the_control") {
        return;
    }
    let (readings, omitted) = readings_beside(Some(|stop| {
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            drop(std::io::pipe().unwrap());
        }
    }));
    assert!(
        omitted > 0,
        "{readings} readings omitted no number: the churn never reached one"
    );
    ran();
}

/// Section 3: under a thread that starts Git children (`git --version`, one after another, each
/// under a deadline), no concurrent reading refuses, every one finds the stable control, and at
/// least one number was omitted.
#[test]
#[expect(clippy::disallowed_methods, reason = "test: starts Git children")]
fn concurrent_readings_beside_git_children_find_the_control() {
    if !clean("descriptors::tests::concurrent_readings_beside_git_children_find_the_control") {
        return;
    }
    let (readings, omitted) = readings_beside(Some(|stop| {
        let limits = crate::process::Limits {
            time: Duration::from_secs(10),
            stdout_bytes: 4096,
            stderr_bytes: 4096,
        };
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            let mut git = std::process::Command::new("git");
            git.arg("--version");
            crate::process::run_bounded(&mut git, b"", limits).unwrap();
        }
    }));
    assert!(
        omitted > 0,
        "{readings} readings omitted no number: the churn never reached one"
    );
    ran();
}

/// Section 3, the unchurned control: with no other thread, 400 concurrent readings all complete,
/// find exactly the stable control and omit nothing.
#[test]
fn concurrent_readings_without_churn_find_the_control_and_omit_nothing() {
    if !clean(
        "descriptors::tests::concurrent_readings_without_churn_find_the_control_and_omit_nothing",
    ) {
        return;
    }
    let (readings, omitted) = readings_beside(None);
    assert_eq!((readings, omitted), (400, 0), "unchurned readings");
    ran();
}

// ---- lane GDOOR ruling 1: the calling thread's table (Vesper's answer 2, sections 1 and 2) ----

/// The listing's name of `number`.
fn named(names: &[std::io::Result<Vec<u8>>], number: RawFd) -> bool {
    names
        .iter()
        .any(|name| matches!(name, Ok(name) if *name == number.to_string().into_bytes()))
}

/// Her member 1: the real reader given a completed empty listing (no name at all, or `.` and `..`
/// only) is [`Uncertain::Entry`] in both modes.
#[test]
fn an_empty_listing_is_no_view_of_the_table() {
    for mode in [Mode::EntryStrict, Mode::ConcurrentSpawn] {
        for keep_dots in [false, true] {
            testing::give_listing(move |names, _| {
                names.clear();
                if keep_dots {
                    names.push(Ok(b".".to_vec()));
                    names.push(Ok(b"..".to_vec()));
                }
            });
            assert_eq!(
                inheritable(mode),
                Err(Uncertain::Entry),
                "an empty listing (dots kept: {keep_dots}), {mode:?}"
            );
        }
    }
}

/// Her member 2: the real reader given its completed listing without one of its three held
/// descriptors (each in turn) is [`Uncertain::Entry`] in both modes.
#[test]
fn a_listing_without_a_held_descriptor_is_no_view_of_the_table() {
    for mode in [Mode::EntryStrict, Mode::ConcurrentSpawn] {
        for which in 0..3 {
            let removed = std::rc::Rc::new(std::cell::Cell::new(false));
            let seen = removed.clone();
            testing::give_listing(move |names, held| {
                let number = held[which];
                seen.set(named(names, number));
                names.retain(
                    |name| !matches!(name, Ok(name) if *name == number.to_string().into_bytes()),
                );
            });
            assert_eq!(
                inheritable(mode),
                Err(Uncertain::Entry),
                "the listing without held descriptor {which}, {mode:?}"
            );
            assert!(
                removed.get(),
                "held descriptor {which} was not listed before it was removed, {mode:?}"
            );
        }
    }
}

/// Her member 3: with its three held descriptors listed (each checked in the listing) beside a
/// stable inheritable control, the real reader returns the control and none of the three, in
/// both modes.
#[test]
fn the_held_descriptors_listed_beside_a_control_return_the_control() {
    const NAME: &str =
        "descriptors::tests::the_held_descriptors_listed_beside_a_control_return_the_control";
    if !clean(NAME) {
        return;
    }
    let (read, write) = inheritable_pipe();
    let mut control = vec![read.as_raw_fd(), write.as_raw_fd()];
    control.sort_unstable();
    for mode in [Mode::EntryStrict, Mode::ConcurrentSpawn] {
        let listed = std::rc::Rc::new(std::cell::Cell::new(None));
        let seen = listed.clone();
        testing::give_listing(move |names, held| {
            seen.set(Some((held, held.map(|number| named(names, number)))));
        });
        let mut found = inheritable(mode).unwrap();
        found.sort_unstable();
        let (held, present) = listed.get().expect("the listing was not given to the seam");
        assert_eq!(
            present, [true; 3],
            "{mode:?}: the held descriptors {held:?} listed"
        );
        assert_eq!(found, control, "{mode:?}: the control");
        assert!(
            held.iter().all(|number| !found.contains(number)),
            "{mode:?}: a held descriptor was returned"
        );
    }
    drop((read, write));
    ran();
}

/// Her member 4: the real reader opens `/proc/thread-self` and, with the main thread alive, finds
/// a stable inheritable control in both modes, on the thread the harness runs it on and on a
/// second thread.
#[test]
fn the_real_reader_reads_the_calling_thread_s_table() {
    const NAME: &str = "descriptors::tests::the_real_reader_reads_the_calling_thread_s_table";
    if !clean(NAME) {
        return;
    }
    let (read, write) = inheritable_pipe();
    let mut control = vec![read.as_raw_fd(), write.as_raw_fd()];
    control.sort_unstable();
    let on_this_thread = |control: &[RawFd]| {
        for mode in [Mode::EntryStrict, Mode::ConcurrentSpawn] {
            let mut found = inheritable(mode).unwrap();
            found.sort_unstable();
            assert_eq!(found, control, "{mode:?}: the control");
            assert_eq!(
                testing::take_opened(),
                Some("/proc/thread-self"),
                "{mode:?}: the directory the reading opened"
            );
        }
    };
    on_this_thread(&control);
    let second = control.clone();
    std::thread::spawn(move || on_this_thread(&second))
        .join()
        .unwrap();
    drop((read, write));
    ran();
}

/// Lane GDOOR ruling 1, L3 (the reviewer's low; Vesper's answer 2, section 2, item 3): the real
/// listing's entry bound, through the reading's bounds seam: with the entries the clean table
/// lists as the bound the reading completes and finds the control; with one fewer, the listing's
/// `entries + 1` sentinel makes it [`Uncertain::Bound`], never a truncated success, in both modes.
#[test]
fn the_real_listing_s_entry_bound_refuses_and_never_returns_part() {
    const NAME: &str =
        "descriptors::tests::the_real_listing_s_entry_bound_refuses_and_never_returns_part";
    if !clean(NAME) {
        return;
    }
    let pipes: Vec<(OwnedFd, OwnedFd)> = (0..4).map(|_| inheritable_pipe()).collect();
    let mut control: Vec<RawFd> = pipes
        .iter()
        .flat_map(|(read, write)| [read.as_raw_fd(), write.as_raw_fd()])
        .collect();
    control.sort_unstable();
    let count = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let seen = count.clone();
    testing::give_listing(move |names, _| seen.set(names.len()));
    let mut found = inheritable(Mode::EntryStrict).unwrap();
    found.sort_unstable();
    assert_eq!(found, control, "the unbounded reading");
    let entries = count.get();
    assert!(entries >= 13, "the clean listing holds {entries} entries");
    for mode in [Mode::EntryStrict, Mode::ConcurrentSpawn] {
        testing::give_bounds(Bounds { entries, ..BOUNDS });
        let mut found = inheritable(mode).unwrap();
        found.sort_unstable();
        assert_eq!(found, control, "{mode:?}: the listing at its bound");
        testing::give_bounds(Bounds {
            entries: entries - 1,
            ..BOUNDS
        });
        assert_eq!(
            inheritable(mode),
            Err(Uncertain::Bound),
            "{mode:?}: the real listing one entry over its bound"
        );
    }
    drop(pipes);
    ran();
}

/// Lane GDOOR ruling 1, Part N5 (Vesper's answer 3 on lane PDOOR, section 4): a held
/// `/proc/thread-self` handle whose filesystem type is not procfs is no view of the table, in both
/// modes, through the type seam; the seam is used by one reading only.
#[test]
fn a_proc_handle_that_is_not_procfs_is_no_view_of_the_table() {
    for mode in [Mode::EntryStrict, Mode::ConcurrentSpawn] {
        testing::give_filesystem_type(nix::sys::statfs::TMPFS_MAGIC);
        assert_eq!(
            inheritable(mode),
            Err(Uncertain::Directory),
            "{mode:?}: a tmpfs type at the held procfs handle"
        );
        // The seam is used once: the next reading of this thread meets the real procfs (its
        // other answers depend on the harness's other threads, so only this one is asserted).
        assert_ne!(
            inheritable(Mode::ConcurrentSpawn),
            Err(Uncertain::Directory),
            "{mode:?}: the real reading after it"
        );
    }
}

/// Lane GDOOR ruling 1, Part N5, the real negative control (where `bwrap` can make a mount
/// namespace): this test binary is run again under `bwrap` with a tmpfs at `/proc` holding a fake
/// `thread-self` whose `fd` lists 0 to 63 and whose `fdinfo` records all say close-on-exec (a clean
/// table that names the reading's own held numbers); the reading there must be
/// [`Uncertain::Directory`]. Where `bwrap` is missing or cannot start, it prints why and proves
/// nothing.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "test: reads its re-run variable and starts bwrap under a deadline"
)]
fn a_tmpfs_mounted_at_proc_gives_no_reading() {
    // A scratch directory beside this test binary (on disk), removed at the end.
    struct Removed(std::path::PathBuf);
    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    const CHILD: &str = "DDF_GDOOR_N5_CHILD";
    if std::env::var_os(CHILD).is_some() {
        println!(
            "N5-CHILD: /proc type {:?}; tmpfs {}; reading {:?}",
            nix::sys::statfs::statfs("/proc").map(|s| s.filesystem_type()),
            nix::sys::statfs::statfs("/proc")
                .is_ok_and(|s| s.filesystem_type() == nix::sys::statfs::TMPFS_MAGIC),
            inheritable(Mode::EntryStrict)
        );
        return;
    }
    let scratch = Removed(
        std::env::current_exe()
            .unwrap()
            .with_file_name(format!("gdoor-n5-{}", std::process::id())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let record = scratch.0.join("record");
    std::fs::write(&record, "pos:\t0\nflags:\t02000002\nmnt_id:\t1\nino:\t1\n").unwrap();
    let mut args: Vec<std::ffi::OsString> = [
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--tmpfs",
        "/proc",
        "--dir",
        "/proc/thread-self/fd",
        "--dir",
        "/proc/thread-self/fdinfo",
    ]
    .iter()
    .map(Into::into)
    .collect();
    for number in 0..64 {
        args.extend([
            "--symlink".into(),
            "/dev/null".into(),
            format!("/proc/thread-self/fd/{number}").into(),
        ]);
        args.extend([
            "--ro-bind".into(),
            record.clone().into_os_string(),
            format!("/proc/thread-self/fdinfo/{number}").into(),
        ]);
    }
    args.extend([
        std::env::current_exe().unwrap().into_os_string(),
        "--exact".into(),
        "descriptors::tests::a_tmpfs_mounted_at_proc_gives_no_reading".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
    ]);
    let mut command = std::process::Command::new("bwrap");
    command.args(&args).env(CHILD, "1");
    let limits = crate::process::Limits {
        time: Duration::from_secs(60),
        stdout_bytes: 1 << 20,
        stderr_bytes: 1 << 20,
    };
    let done = match crate::process::run_bounded(&mut command, &[], limits) {
        Ok(done) => done,
        Err(error) => {
            println!("N5-CONTROL: not run: bwrap could not be started: {error}");
            return;
        }
    };
    let out = String::from_utf8_lossy(&done.stdout);
    // libtest prints the test's name on the same line before the child's own words.
    let line = out
        .lines()
        .find_map(|line| line.split_once("N5-CHILD:").map(|(_, words)| words));
    let Some(line) = line else {
        println!(
            "N5-CONTROL: not run: bwrap did not run the test (exit {:?}; stdout {}; stderr {})",
            done.status.code(),
            out.trim(),
            String::from_utf8_lossy(&done.stderr).trim()
        );
        return;
    };
    println!("N5-CONTROL: ran under bwrap: {line}");
    assert!(
        line.contains("; tmpfs true;"),
        "the control's /proc is not a tmpfs: {line}"
    );
    assert!(
        line.ends_with("reading Err(Directory)"),
        "a tmpfs at /proc gave a reading: {line}"
    );
}
