use super::{
    BOUNDS, Bounds, EVERY, EXECUTABLE_UNPROVEN, Ended, Mode, RestartError, Uncertain, image,
    inheritable, inheritable_from, reserve, reserved, restart, restart_ended, testing,
};
use nix::fcntl::OFlag;
use std::ffi::{CString, OsString};
use std::os::fd::{AsRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::OsStringExt as _;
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
        .collect::<Vec<RawFd>>()
        .into_iter()
        // The listing's own descriptor is closed by now: a close action for its number could
        // close what the restart opens under it.
        .filter(|descriptor| {
            std::fs::symlink_metadata(format!("/proc/self/fd/{descriptor}")).is_ok()
        })
        .collect()
}
/// Lane PDOOR ruling 8: this library test binary runs its members on several threads of one
/// process, and a re-run started by [`clean`] receives every descriptor this process holds open
/// across `exec` at its spawn that [`listed`] did not list. Each member that, outside a clean
/// re-run, holds such a descriptor or calls [`restart`] or [`restart_ended`] takes this lock for
/// its whole body; [`clean`] holds it from before its listing through its re-run and the check of
/// the re-run's result. A guard poisoned by a failing member is recovered.
static INHERITABLE: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// The guard of [`INHERITABLE`].
pub(crate) fn inheritable_held() -> std::sync::MutexGuard<'static, ()> {
    INHERITABLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
/// `true` in the clean re-run of the test `name`, where its body runs and ends with [`ran`];
/// otherwise run it again, alone, through [`restart`] with a close action for every descriptor
/// above 2 this process lists (a superset of the inheritable ones), panic unless its body ran to
/// its end, and `false`: the caller returns. The marker is loop-proof: a re-run never re-runs.
/// The re-run reads its own table first ([`starts_clean`]) and takes no lock.
#[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
fn clean(name: &str) -> bool {
    if let Some(running) = std::env::var_os(RERUN) {
        assert_eq!(running, name, "the re-run of another test reached this one");
        starts_clean(name);
        return true;
    }
    let held = inheritable_held();
    let code = restart(
        &listed(),
        &alone(name),
        &environment(&[(RERUN, name.into())]),
    )
    .unwrap_or_else(|error| panic!("the clean re-run of {name} was not started: {error:?}"));
    assert_eq!(
        code, RAN,
        "the clean re-run of {name} (its words are above)"
    );
    drop(held);
    false
}
/// The clean baseline of the re-run of `name` (lane RERUN; Vesper's answer 18), before its body
/// and before any descriptor or fault of the body's: the real reading completes and finds no
/// inheritable descriptor above 2. What the body makes afterwards is its own; the half a member
/// starts through [`restart`] ([`the_restarted_half`]) does not come here.
fn starts_clean(name: &str) {
    let found = inheritable(Mode::EntryStrict).map(|mut found| {
        found.sort_unstable();
        found
    });
    // (this reading's trace is not the body's)
    testing::take_opened();
    assert_eq!(
        found,
        Ok(vec![]),
        "the clean re-run of {name} started with an inheritable descriptor, or its reading did not complete"
    );
}
/// The end of a clean re-run's body: the process ends with [`RAN`].
fn ran() -> ! {
    std::process::exit(RAN)
}
/// An inheritable pipe (nix's `pipe`: no close-on-exec), both ends.
fn inheritable_pipe() -> (OwnedFd, OwnedFd) {
    nix::unistd::pipe().unwrap()
}

/// The file where [`the_baseline_probe`] writes what became of it.
const PROBE_SAYS: &str = "DDF_RERUN_CORE_PROBE_SAYS";
/// What the probe's body writes.
const PROBE_BODY: &str = "the probe's body ran";
/// The exit status of a probe that panicked, once its words are written: the harness of that
/// child reports no failed test into this suite's output.
const PROBE_PANICKED: i32 = 43;

/// The clean re-run that [`a_purported_clean_child_with_an_inherited_descriptor_fails_before_its_body`]
/// starts by hand: with [`PROBE_SAYS`] set, its body and any panic of it write there. Run by the
/// harness alone it is a member like any other.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "test: reads where it writes what became of it"
)]
fn the_baseline_probe() {
    let says = std::env::var_os(PROBE_SAYS).map(std::path::PathBuf::from);
    let write = |path: &std::path::Path, words: &str| {
        use std::io::Write as _;
        let mut options = std::fs::OpenOptions::new();
        let mut file = options.append(true).create(true).open(path).unwrap();
        writeln!(file, "{words}").unwrap();
    };
    if let Some(path) = says.clone() {
        std::panic::set_hook(Box::new(move |panic| {
            write(&path, &panic.to_string());
            std::process::exit(PROBE_PANICKED);
        }));
    }
    if !clean("descriptors::tests::the_baseline_probe") {
        return;
    }
    if let Some(path) = says {
        write(&path, PROBE_BODY);
    }
    ran();
}

/// Lane RERUN (Vesper's answer 18): a purported clean re-run, started as [`clean`] starts one but
/// for the close actions of one inheritable pipe, fails on [`starts_clean`], which names the
/// pipe's two numbers, before its body; started with them, its body runs.
#[test]
fn a_purported_clean_child_with_an_inherited_descriptor_fails_before_its_body() {
    const PROBE: &str = "descriptors::tests::the_baseline_probe";
    let _held = inheritable_held();
    let (read, write) = inheritable_pipe();
    let mut pipe = [read.as_raw_fd(), write.as_raw_fd()];
    pipe.sort_unstable();
    let says = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("rerun-probe-{}", std::process::id()));
    let started = |plan: &[RawFd]| {
        let _ = std::fs::remove_file(&says);
        let code = restart(
            plan,
            &alone(PROBE),
            &environment(&[
                (RERUN, PROBE.into()),
                (PROBE_SAYS, says.clone().into_os_string()),
            ]),
        );
        let said = std::fs::read_to_string(&says).unwrap_or_default();
        let _ = std::fs::remove_file(&says);
        (code.ok(), said)
    };
    let every = listed();
    assert!(pipe.iter().all(|end| every.contains(end)), "{every:?}");
    let but_the_pipe: Vec<RawFd> = every
        .iter()
        .copied()
        .filter(|number| !pipe.contains(number))
        .collect();

    let (code, said) = started(&but_the_pipe);
    assert!(
        !said.contains(PROBE_BODY),
        "THE BODY RAN beside an inherited pipe ({code:?}): {said}"
    );
    assert_eq!(code, Some(PROBE_PANICKED), "{said}");
    assert!(
        said.contains("the clean re-run of descriptors::tests::the_baseline_probe started with")
            && said.contains(&format!("left: Ok({pipe:?})")),
        "another failure than the baseline's, or not {pipe:?}: {said}"
    );

    let (code, said) = started(&every);
    assert_eq!(
        (code, said.trim_end()),
        (Some(RAN), PROBE_BODY),
        "(the clean counterpart)"
    );
    drop((read, write));
}

/// Lane RERUN (Vesper's answer 18): a baseline reading that does not complete fails the clean
/// re-run, whatever kept it from completing; a complete one beside a close-on-exec pipe does not.
#[test]
fn a_baseline_reading_that_does_not_complete_fails_the_clean_rerun() {
    const NAME: &str =
        "descriptors::tests::a_baseline_reading_that_does_not_complete_fails_the_clean_rerun";
    if !clean(NAME) {
        return;
    }
    for kind in EVERY {
        testing::give_fault(kind);
        let failed = std::panic::catch_unwind(|| starts_clean(NAME)).expect_err("it passed");
        let words = failed.downcast_ref::<String>().unwrap();
        assert!(words.contains(&format!("left: Err({kind:?})")), "{words}");
    }
    let cloexec = std::io::pipe().unwrap();
    starts_clean(NAME);
    drop(cloexec);
    ran();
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
    let Some(mut expects) = std::env::var_os(HALF_EXPECTS) else {
        return;
    };
    // `@PATH`: what the step between the plan and the spawn wrote there.
    if let Some(path) = expects.to_str().and_then(|text| text.strip_prefix('@')) {
        expects = std::fs::read_to_string(path).unwrap().into();
    }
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
        // The step's pipe takes numbers only known when it runs (the restart holds its executable's
        // handle by then): the step writes them where the restarted half reads its expectation.
        let written = std::env::current_exe()
            .unwrap()
            .with_file_name(format!("gdoor-made-{}", std::process::id()));
        let expected = if case == "made" {
            let (made, there) = (made.clone(), written.clone());
            testing::give_between_then(move || {
                let mut numbers = made.borrow().clone();
                numbers.sort_unstable();
                std::fs::write(&there, format!("{numbers:?}")).unwrap();
            });
            format!("@{}", written.display())
        } else {
            "[]".to_owned()
        };
        let code = restart(
            &plan,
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
            let mut numbers = made.borrow().clone();
            numbers.sort_unstable();
            assert_eq!(numbers.len(), 2, "made: the step's pipe");
            let _ = std::fs::remove_file(&written);
        }
        drop((a, b, kept));
    }
    ran();
}

/// Item 5: a close action that cannot be added (a number out of range) and a spawn that fails
/// are errors after the image is bound, and nothing is started; the started program's exit status
/// is returned.
#[test]
fn a_close_action_or_spawn_failure_is_an_error() {
    const HALF: &str = "descriptors::tests::the_restarted_half";
    let _held = inheritable_held();
    for bad in [-1, RawFd::MAX] {
        assert!(
            matches!(restart(&[bad], &alone(HALF), &[]), Err(RestartError::Io(_))),
            "the close action for {bad}"
        );
        assert_eq!(testing::take_spawned(), None, "the close action for {bad}");
    }
    testing::give_spawn_program("/nonexistent/ddf-gdoor");
    let missing = restart(&[], &alone(HALF), &[]);
    assert!(
        matches!(&missing, Err(RestartError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound),
        "a program that does not exist: {missing:?}"
    );
    assert_eq!(
        restart(
            &[],
            &alone("descriptors::tests::no_such_test"),
            &environment(&[])
        )
        .ok(),
        Some(0)
    );
    assert_eq!(
        restart(
            &[],
            &alone("descriptors::tests::the_restarted_exit"),
            &environment(&[(EXIT, "set".into())])
        )
        .ok(),
        Some(EXITED)
    );
}

/// What the restarted program sets as its exit status in
/// [`a_close_action_or_spawn_failure_is_an_error`].
const EXIT: &str = "DDF_GDOOR_CORE_EXIT";

/// The status [`the_restarted_exit`] exits with.
const EXITED: i32 = 9;

/// Run by [`restart`] with `EXIT` set: exits with [`EXITED`]; otherwise nothing.
#[test]
#[expect(clippy::disallowed_methods, reason = "test: reads its marker")]
fn the_restarted_exit() {
    if std::env::var_os(EXIT).is_some() {
        std::process::exit(EXITED);
    }
}

/// A planned number that the image's handle takes (another thread closed it after the reading)
/// is not closed by its close action: the handle moves to a number outside the plan, and the
/// restart starts it.
#[test]
fn a_planned_number_the_image_handle_takes_is_not_closed_under_it() {
    const HALF: &str = "descriptors::tests::the_restarted_half";
    if !clean("descriptors::tests::a_planned_number_the_image_handle_takes_is_not_closed_under_it")
    {
        return;
    }
    let (read, write) = inheritable_pipe();
    let mut plan = vec![read.as_raw_fd(), write.as_raw_fd()];
    plan.sort_unstable();
    // Both planned numbers are free again: the image's handle takes the lower one.
    drop((read, write));
    let code = restart(
        &plan,
        &alone(HALF),
        &environment(&[(HALF_EXPECTS, "[]".into()), (RERUN, HALF.into())]),
    );
    let spawned = testing::take_spawned();
    assert_eq!(code.as_ref().ok(), Some(&RAN), "{code:?}");
    let number = spawned
        .as_deref()
        .and_then(|program| program.strip_prefix("/proc/thread-self/fd/"))
        .and_then(|number| number.parse::<RawFd>().ok());
    assert!(
        number.is_some_and(|number| !plan.contains(&number)),
        "{spawned:?} is on the plan {plan:?}"
    );
    ran();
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

/// The variable that tells [`the_ending_half`] how to end: `exit-N`, `signal-NAME` or
/// `blocked-NAME` (the signal blocked first).
const ENDS: &str = "DDF_PDOOR_CORE_ENDS";

/// The half of [`a_restarted_program_s_end_is_reported_and_repeated`] that ends through
/// [`super::end_as`]: run by a restart with [`ENDS`] set; run by the harness alone it does
/// nothing.
#[test]
#[expect(clippy::disallowed_methods, reason = "test: reads how it must end")]
fn the_ending_half() {
    let Some(ends) = std::env::var_os(ENDS) else {
        return;
    };
    let ends = ends.into_string().unwrap();
    let signal = |name: &str| name.parse::<nix::sys::signal::Signal>().unwrap();
    let ended = if let Some(code) = ends.strip_prefix("exit-") {
        Ended::Exited(code.parse().unwrap())
    } else if let Some(name) = ends.strip_prefix("blocked-") {
        let mut set = nix::sys::signal::SigSet::empty();
        set.add(signal(name));
        set.thread_block().unwrap();
        Ended::Signaled(signal(name))
    } else {
        Ended::Signaled(signal(ends.strip_prefix("signal-").unwrap()))
    };
    super::end_as(ended);
}

/// Lane PDOOR (KI-460; Vesper's answer 0 on its plan, section 3, option (ii)): a restarted
/// program's end is reported as it was (an exit code, or the signal that ended it), and
/// [`super::end_as`] repeats it in the process that calls it: the same code, or the same signal,
/// also where that signal was blocked there. [`restart`] keeps its code: 128 plus the signal.
#[test]
fn a_restarted_program_s_end_is_reported_and_repeated() {
    use nix::sys::signal::Signal;
    let _held = inheritable_held();
    let end = |how: &str| {
        restart_ended(
            &[],
            &alone("descriptors::tests::the_ending_half"),
            &environment(&[(ENDS, how.into())]),
        )
        .unwrap()
    };
    assert_eq!(end("exit-0"), Ended::Exited(0));
    assert_eq!(end("exit-7"), Ended::Exited(7));
    for signal in [
        Signal::SIGTERM,
        Signal::SIGINT,
        Signal::SIGHUP,
        Signal::SIGUSR1,
    ] {
        assert_eq!(
            end(&format!("signal-{}", signal.as_str())),
            Ended::Signaled(signal),
            "{signal:?}"
        );
        assert_eq!(
            end(&format!("blocked-{}", signal.as_str())),
            Ended::Signaled(signal),
            "{signal:?} blocked before it was raised"
        );
    }
    assert_eq!(Ended::Signaled(Signal::SIGTERM).code(), 143);
    assert_eq!(Ended::Exited(3).code(), 3);
    assert_eq!(
        restart(
            &[],
            &alone("descriptors::tests::the_ending_half"),
            &environment(&[(ENDS, "signal-SIGTERM".into())]),
        )
        .ok(),
        Some(143)
    );
}

/// The ending half run directly by this test binary (no restart), with [`ENDS`] set to `how`
/// and, with `ignored`, `ignored` set to be ignored first by a shell that then becomes it (an
/// ignored disposition survives `exec`): its exit status.
#[expect(
    clippy::disallowed_methods,
    reason = "test: runs the ending half directly, the comparison's clean run"
)]
fn ended_directly(how: &str, ignored: Option<&str>) -> std::process::ExitStatus {
    let exe = std::env::current_exe().unwrap();
    let mut command = std::process::Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(format!(
            "{}exec \"$0\" descriptors::tests::the_ending_half --exact --quiet --test-threads=1",
            ignored
                .map(|name| format!("trap '' {name}; "))
                .unwrap_or_default()
        ))
        .arg(exe)
        .env(ENDS, how)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command.status().unwrap()
}

/// Reviewer L1 (Vesper's answer 3 on lane PDOOR, section 4): Rust's runtime takes the first
/// SIGSEGV or SIGBUS a process gets and restores the default; [`super::end_as`] raises a second
/// time, so a program that ends by one of them is seen to end by it, restarted or not: the
/// restarted half ends by the signal, as the same half run directly does.
#[test]
fn a_signal_the_runtime_takes_once_still_ends_the_program_by_that_signal() {
    use nix::sys::signal::Signal;
    use std::os::unix::process::ExitStatusExt as _;
    let _held = inheritable_held();
    for signal in [Signal::SIGSEGV, Signal::SIGBUS] {
        let how = format!("signal-{}", signal.as_str());
        let restarted = restart_ended(
            &[],
            &alone("descriptors::tests::the_ending_half"),
            &environment(&[(ENDS, how.clone().into())]),
        )
        .unwrap();
        assert_eq!(restarted, Ended::Signaled(signal), "{signal:?}: restarted");
        assert_eq!(
            ended_directly(&how, None).signal(),
            Some(signal as i32),
            "{signal:?}: run directly"
        );
    }
}

/// Reviewer L1, the numeric fallback's control: where both raises return (the signal is ignored
/// in the process that ends), [`super::end_as`] exits with 128 plus the signal's number.
#[test]
fn an_ignored_signal_ends_by_its_number() {
    use nix::sys::signal::Signal;
    let status = ended_directly("signal-SIGUSR1", Some("USR1"));
    assert_eq!(
        status.code(),
        Some(128 + Signal::SIGUSR1 as i32),
        "{status:?}"
    );
    // (control) the same half, the signal not ignored, ends by it.
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&ended_directly("signal-SIGUSR1", None)),
        Some(Signal::SIGUSR1 as i32)
    );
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

// ---- Lane GDOOR ruling 1, Part L: the restart binds the running image (Vesper's answers 3a, 3b) ----

/// One line straight to standard error (the harness does not hold it back): a hosted run's log
/// shows it whether the member passes or not.
fn record_line(line: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Her 3b member 1 (the direct control, on whatever filesystem holds this test binary: the lane's
/// target on btrfs, where the `maps` device differs from the handle's) with 3a's direct dirty
/// case: in a clean re-run, an inheritable pipe and an inheritable socket pair; the restart binds
/// the running image, starts it through its held descriptor (`/proc/thread-self/fd/N`, never a
/// name), exactly once, and the restarted half's own complete reading finds no inheritable
/// descriptor: neither the pipe, the sockets nor the executable's handle survived the `exec`.
/// The record line names only `device-equal`, `inode-equal`, the comparison and the restart count.
#[test]
fn a_direct_restart_binds_the_running_image_and_starts_its_held_descriptor() {
    const NAME: &str = "descriptors::tests::a_direct_restart_binds_the_running_image_and_starts_its_held_descriptor";
    const HALF: &str = "descriptors::tests::the_restarted_half";
    if !clean(NAME) {
        return;
    }
    let (read, write) = inheritable_pipe();
    let (left, right) = std::os::unix::net::UnixStream::pair().unwrap();
    for socket in [&left, &right] {
        nix::fcntl::fcntl(
            socket,
            nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::empty()),
        )
        .unwrap();
    }
    let mut plan = inheritable(Mode::EntryStrict).unwrap();
    plan.sort_unstable();
    let mut held = vec![
        read.as_raw_fd(),
        write.as_raw_fd(),
        left.as_raw_fd(),
        right.as_raw_fd(),
    ];
    held.sort_unstable();
    assert_eq!(
        plan, held,
        "the control: the pipe and the sockets are inheritable"
    );
    let code = restart(
        &plan,
        &alone(HALF),
        &environment(&[(HALF_EXPECTS, "[]".into()), (RERUN, HALF.into())]),
    );
    let spawned = testing::take_spawned();
    let image = testing::take_image_record();
    assert_eq!(
        code.as_ref().ok(),
        Some(&RAN),
        "the restarted half must find no inheritable descriptor: {code:?}"
    );
    let number = spawned
        .as_deref()
        .and_then(|program| program.strip_prefix("/proc/thread-self/fd/"))
        .and_then(|number| number.parse::<RawFd>().ok());
    assert!(
        number.is_some_and(|number| number > 2 && !plan.contains(&number)),
        "the restart started {spawned:?}, not its held descriptor of the image"
    );
    let image = image.expect("the bound image's record");
    assert!(
        image.inode_equal && image.compared > 0 && !image.layout.is_empty(),
        "{image:?}"
    );
    record_line(&format!(
        "GDOOR-L-DIRECT: device-equal={} inode-equal={} comparison=equal compared-bytes={} \
         layout={} restarts=1 answer={RAN}",
        image.device_equal, image.inode_equal, image.compared, image.layout
    ));
    drop((read, write, left, right));
    ran();
}

/// 3b member 4 at the restart (with 3a section 2.2): an image that cannot be bound, a live image
/// that differs from its file in one byte (a counterfeit whose file is the same inode) and a
/// mapping changed by the time `maps` is read again each give
/// [`RestartError::ExecutableUnproven`], whose words are the fixed line; no step between the plan
/// and the spawn runs and nothing is started.
#[test]
fn an_image_that_cannot_be_bound_starts_nothing() {
    use std::cell::Cell;
    use std::rc::Rc;
    const NAME: &str = "descriptors::tests::an_image_that_cannot_be_bound_starts_nothing";
    const HALF: &str = "descriptors::tests::the_restarted_half";
    if !clean(NAME) {
        return;
    }
    let cases: [(&str, fn()); 4] = [
        ("unbound", testing::give_image_fault),
        ("a counterfeit live image", || testing::give_mem_change(0)),
        ("a changed mapping", testing::give_maps_change),
        (
            "an executable handle of another inode",
            testing::give_inode_change,
        ),
    ];
    for (case, give) in cases {
        give();
        let stepped = Rc::new(Cell::new(false));
        let step = stepped.clone();
        testing::give_between(move || step.set(true));
        let answer = restart(
            &[],
            &alone(HALF),
            &environment(&[(HALF_EXPECTS, "[]".into()), (RERUN, HALF.into())]),
        );
        let started = testing::take_spawned();
        testing::give_between(|| {});
        testing::between_plan_and_spawn();
        assert!(
            matches!(answer, Err(RestartError::ExecutableUnproven)),
            "{case}: was restarted: {answer:?}"
        );
        assert_eq!(started, None, "{case}: a program was started");
        assert!(!stepped.get(), "{case}: the restart planned");
        assert_eq!(
            RestartError::ExecutableUnproven.to_string(),
            EXECUTABLE_UNPROVEN
        );
    }
    // The control: the same restart, unchanged, binds and starts.
    assert_eq!(
        restart(
            &[],
            &alone(HALF),
            &environment(&[(HALF_EXPECTS, "[]".into()), (RERUN, HALF.into())]),
        )
        .ok(),
        Some(RAN)
    );
    ran();
}

/// 3b member 6 (the swap control): a copy of this test binary, started by its name, renames that
/// name away and puts a recording script under it, then restarts: the restarted program is the
/// original image (its `/proc/self/exe` names the renamed file) and the script records nothing.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "test: reads its phase and starts the copy and `cp` under a deadline"
)]
fn a_replaced_executable_name_does_not_redirect_the_restart() {
    const NAME: &str =
        "descriptors::tests::a_replaced_executable_name_does_not_redirect_the_restart";
    struct RemovedDir(std::path::PathBuf);
    impl Drop for RemovedDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    const PHASE: &str = "DDF_GDOOR_SWAP_PHASE";
    const DIR: &str = "DDF_GDOOR_SWAP_DIR";
    let args = |image: &std::path::Path| {
        vec![
            c(image.as_os_str().as_encoded_bytes()),
            c(NAME),
            c("--exact"),
            c("--nocapture"),
            c("--test-threads=1"),
        ]
    };
    match std::env::var_os(PHASE)
        .as_deref()
        .and_then(|phase| phase.to_str())
    {
        Some("2") => {
            println!(
                "SWAP-PHASE2 exe {}",
                std::fs::read_link("/proc/self/exe").unwrap().display()
            );
            ran();
        }
        Some("1") => {
            let dir = std::path::PathBuf::from(std::env::var_os(DIR).unwrap());
            let image = dir.join("image");
            std::fs::rename(&image, dir.join("image.orig")).unwrap();
            let record = dir.join("replacement-started");
            std::fs::write(
                &image,
                format!(
                    "#!/bin/sh\necho started >> '{}'\nexit 97\n",
                    record.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&image, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
            let (read, write) = inheritable_pipe();
            let plan = inheritable(Mode::ConcurrentSpawn).unwrap();
            let code = restart(&plan, &args(&image), &environment(&[(PHASE, "2".into())]));
            println!("SWAP-PHASE1 restart {code:?}");
            drop((read, write));
            if code.as_ref().ok() == Some(&RAN) {
                std::process::exit(RAN);
            }
            panic!("the swap's restart: {code:?}");
        }
        _ => {}
    }
    let exe = std::env::current_exe().unwrap();
    let dir = RemovedDir(exe.with_file_name(format!("gdoor-swap-{}", std::process::id())));
    std::fs::create_dir(&dir.0).unwrap();
    let image = dir.0.join("image");
    let limits = crate::process::Limits {
        time: Duration::from_secs(120),
        stdout_bytes: 1 << 20,
        stderr_bytes: 1 << 20,
    };
    // The copy is made by a child (`cp`), so no writer of it is ever held in this process.
    let mut copy = std::process::Command::new("cp");
    copy.arg(&exe).arg(&image);
    let copied = crate::process::run_bounded(&mut copy, &[], limits).unwrap();
    assert!(copied.status.success(), "the copy of the test binary");
    let mut first = std::process::Command::new(&image);
    first
        .args(args(&image).iter().skip(1).map(|arg| arg.to_str().unwrap()))
        .env(PHASE, "1")
        .env(DIR, &dir.0);
    let done = crate::process::run_bounded(&mut first, &[], limits).unwrap();
    let out = String::from_utf8_lossy(&done.stdout);
    assert_eq!(
        done.status.code(),
        Some(RAN),
        "the swap: {out} {}",
        String::from_utf8_lossy(&done.stderr)
    );
    assert!(
        !dir.0.join("replacement-started").exists(),
        "the restart started the replacement: {out}"
    );
    let original = dir.0.join("image.orig");
    assert!(
        out.contains(&format!("SWAP-PHASE2 exe {}", original.display())),
        "the restarted program is not the original image: {out}"
    );
}

// ---- The image proof on given bytes (3b member 4 and member 5) ----

/// A source of given bytes at a base offset; `short` ends it early (a short read).
struct Bytes {
    base: u64,
    data: Vec<u8>,
    short: Option<u64>,
}

impl image::At for Bytes {
    fn at(&mut self, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
        let end = self.short.unwrap_or(u64::MAX);
        let Some(index) = offset.checked_sub(self.base) else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        if offset >= end {
            return Ok(0);
        }
        let index = usize::try_from(index).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        let rest = self.data.get(index..).unwrap_or(&[]);
        let limit = usize::try_from((end - offset).min(buf.len() as u64))
            .map_err(|_| std::io::ErrorKind::InvalidInput)?;
        let count = rest.len().min(limit);
        buf[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }
}

/// The load bias of the given image's live copy.
const BIAS: u64 = 0x5555_0000_0000;

/// Program-header entries: type, flags, offset, address, file size, memory size.
type Loads = Vec<(u32, u32, u64, u64, u64, u64)>;

/// A given ELF image: its file, the program-header entries (type, flags, offset, address, file
/// size, memory size) and the file offset of its program-header table.
struct Given {
    file: Vec<u8>,
    loads: Loads,
    table: usize,
}

impl Given {
    /// Read-only (headers) at 0, executable at 0x1000 (two pages, the anchor in the first),
    /// read-only at 0x3000, writable at 0x3800 (loaded at 0x4800).
    fn new() -> Self {
        let mut file: Vec<u8> = (0..0x3a00_u32)
            .map(|i| u8::try_from(i.wrapping_mul(2_654_435_761) >> 24).unwrap())
            .collect();
        file[..64].fill(0);
        Self {
            file: std::mem::take(&mut file),
            loads: vec![
                (1, 4, 0, 0, 0x800, 0x800),
                (1, 5, 0x1000, 0x1000, 0x2000, 0x2000),
                (1, 4, 0x3000, 0x3000, 0x400, 0x400),
                (1, 6, 0x3800, 0x4800, 0x200, 0x400),
            ],
            table: 64,
        }
    }
    /// The shape of one non-writable segment (lane GDOOR ruling 2, Vesper's answer 4): read and
    /// executable at file offset 0, holding the ELF header, the program-header table, the text
    /// with the anchor and later read-only bytes (to 0x3400); writable at 0x3800 (loaded at 0x4800).
    fn one_segment() -> Self {
        let mut given = Self::new();
        given.loads = vec![
            (1, 5, 0, 0, 0x3400, 0x3400),
            (1, 6, 0x3800, 0x4800, 0x200, 0x400),
        ];
        given
    }
    /// The file with its header and program headers written.
    fn bytes(&self, change: impl Fn(&mut Vec<u8>)) -> Vec<u8> {
        let mut file = self.file.clone();
        file[..4].copy_from_slice(b"\x7fELF");
        file[4] = 2;
        file[5] = 1;
        file[6] = 1;
        file[16..18].copy_from_slice(&3_u16.to_le_bytes());
        file[20..24].copy_from_slice(&1_u32.to_le_bytes());
        file[32..40].copy_from_slice(&(self.table as u64).to_le_bytes());
        file[54..56].copy_from_slice(&56_u16.to_le_bytes());
        file[56..58].copy_from_slice(&u16::try_from(self.loads.len()).unwrap().to_le_bytes());
        for (index, (kind, flags, offset, vaddr, filesz, memsz)) in self.loads.iter().enumerate() {
            let at = self.table + index * 56;
            file[at..at + 4].copy_from_slice(&kind.to_le_bytes());
            file[at + 4..at + 8].copy_from_slice(&flags.to_le_bytes());
            file[at + 8..at + 16].copy_from_slice(&offset.to_le_bytes());
            file[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
            file[at + 24..at + 32].copy_from_slice(&vaddr.to_le_bytes());
            file[at + 32..at + 40].copy_from_slice(&filesz.to_le_bytes());
            file[at + 40..at + 48].copy_from_slice(&memsz.to_le_bytes());
            file[at + 48..at + 56].copy_from_slice(&0x1000_u64.to_le_bytes());
        }
        change(&mut file);
        file
    }
}

/// The live copy of `file` as the loader maps it at [`BIAS`]: each loadable segment's file bytes
/// at its address (the writable one's relocated: each byte changed), zero elsewhere.
fn live(file: &[u8], loads: &Loads) -> Vec<u8> {
    let mut memory = vec![0_u8; 0x5000];
    for (_, flags, offset, vaddr, filesz, _) in loads {
        let (offset, vaddr, filesz) = (
            usize::try_from(*offset).unwrap(),
            usize::try_from(*vaddr).unwrap(),
            usize::try_from(*filesz).unwrap(),
        );
        for i in 0..filesz {
            memory[vaddr + i] = if flags & 2 == 0 {
                file[offset + i]
            } else {
                file[offset + i] ^ 0x5a
            };
        }
    }
    memory
}

/// The executable mapping of the given image's live copy, with the anchor in its first page.
fn given_mapping() -> (image::Mapping, u64) {
    let maps = format!(
        "{:x}-{:x} r-xp 00001000 00:26 7 /given\n",
        BIAS + 0x1000,
        BIAS + 0x3000
    );
    let mapping =
        image::anchor_mapping(maps.as_bytes(), BIAS + 0x1100, &image::IMAGE_BOUNDS).unwrap();
    (mapping, BIAS + 0x1100)
}

/// [`image::prove`] on `file` against `memory`, under `bounds`, the clock at `now`.
fn prove_given(
    file: &[u8],
    memory: Vec<u8>,
    short_file: Option<u64>,
    short_live: Option<u64>,
    bounds: &image::ImageBounds,
    now: Duration,
) -> Result<u64, image::Unproven> {
    let (mapping, anchor) = given_mapping();
    let len = file.len() as u64;
    let mut file = Bytes {
        base: 0,
        data: file.to_vec(),
        short: short_file,
    };
    let mut memory = Bytes {
        base: BIAS,
        data: memory,
        short: short_live,
    };
    image::prove(
        &mapping,
        anchor,
        &mut file,
        len,
        &mut memory,
        bounds,
        &mut || now,
    )
}

/// 3b member 4 (the ELF and parser seams): the given image is proved, its non-writable segments
/// compared; each malformed header or segment table is unproven. The live copy of each malformed
/// image carries the same bytes, so its refusal is the parser's own and not the comparison's.
#[test]
fn the_image_proof_refuses_every_malformed_image() {
    let given = Given::new();
    let good = given.bytes(|_| {});
    let memory = || live(&good, &given.loads);
    let bounds = image::IMAGE_BOUNDS;
    assert_eq!(
        prove_given(&good, memory(), None, None, &bounds, Duration::ZERO),
        Ok(0x800 + 0x2000 + 0x400),
        "the control: the given image, its writable segment relocated"
    );
    let header = |at: usize, value: &'static [u8]| {
        given.bytes(move |file| file[at..at + value.len()].copy_from_slice(value))
    };
    let malformed: Vec<(&str, Vec<u8>)> = vec![
        ("a wrong magic", header(0, b"\x7fELG")),
        ("the 32-bit class", header(4, &[1])),
        ("the other byte order", header(5, &[2])),
        ("version 0", header(20, &[0, 0, 0, 0])),
        ("a relocatable object", header(16, &[1, 0])),
        ("a wrong program-header size", header(54, &[32, 0])),
        ("no program header", header(56, &[0, 0])),
        (
            "more program headers than the bound",
            header(56, &[0xff, 0xff]),
        ),
        (
            "a table offset that overflows",
            header(32, &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
        ),
        (
            "a table outside the file",
            header(32, &[0, 0x3a, 0, 0, 0, 0, 0, 0]),
        ),
    ];
    for (case, file) in malformed {
        assert_eq!(
            prove_given(
                &file,
                live(&file, &given.loads),
                None,
                None,
                &bounds,
                Duration::ZERO
            ),
            Err(image::Unproven),
            "{case}"
        );
    }
    let with = |change: &dyn Fn(&mut Loads)| {
        let mut given = Given::new();
        change(&mut given.loads);
        given.bytes(|_| {})
    };
    let segments: Vec<(&str, Vec<u8>)> = vec![
        ("no executable segment", with(&|loads| loads[1].1 = 4)),
        ("overlapping segments", with(&|loads| loads[2].3 = 0x2800)),
        (
            "a segment outside the file",
            with(&|loads| loads[2].4 = 0x10_0000),
        ),
        (
            "more in the file than in memory",
            with(&|loads| loads[2].5 = 0x100),
        ),
        (
            "no segment holds the anchor",
            with(&|loads| loads[1].3 = 0x1200),
        ),
        (
            "the anchor's segment is writable",
            with(&|loads| loads[1].1 = 7),
        ),
        (
            "no compared segment holds the headers",
            with(&|loads| {
                loads[0].1 = 6;
                loads[2].1 = 6;
            }),
        ),
    ];
    for (case, file) in segments {
        assert_eq!(
            prove_given(
                &file,
                live(&file, &given.loads),
                None,
                None,
                &bounds,
                Duration::ZERO
            ),
            Err(image::Unproven),
            "{case}"
        );
    }
}

/// 3b member 4 (the comparison's seams) and member 5 (the relocation control): a differing header,
/// anchor-segment or independent read-only byte, a short read of either side, the byte ceiling and
/// the time bound are each unproven; a differing writable byte is not compared.
#[test]
fn the_image_proof_compares_every_read_only_segment_and_refuses_every_shortfall() {
    let given = Given::new();
    let good = given.bytes(|_| {});
    let memory = || live(&good, &given.loads);
    let bounds = image::IMAGE_BOUNDS;
    let differs = |at: u64| {
        let mut memory = memory();
        memory[usize::try_from(at).unwrap()] ^= 1;
        memory
    };
    let small = image::ImageBounds {
        image_bytes: 0x1000,
        ..bounds
    };
    let cases: Vec<(&str, Result<u64, image::Unproven>)> = vec![
        (
            "a header byte differs",
            prove_given(&good, differs(0x10), None, None, &bounds, Duration::ZERO),
        ),
        (
            "an anchor-segment byte a page past the anchor differs",
            prove_given(&good, differs(0x2800), None, None, &bounds, Duration::ZERO),
        ),
        (
            "an independent read-only byte differs",
            prove_given(&good, differs(0x3010), None, None, &bounds, Duration::ZERO),
        ),
        (
            "a short live read",
            prove_given(
                &good,
                memory(),
                None,
                Some(BIAS + 0x3100),
                &bounds,
                Duration::ZERO,
            ),
        ),
        (
            "a short file read",
            prove_given(&good, memory(), Some(0x2100), None, &bounds, Duration::ZERO),
        ),
        (
            "a short read of both sides at the same byte",
            prove_given(
                &good,
                memory(),
                Some(0x3100),
                Some(BIAS + 0x3100),
                &bounds,
                Duration::ZERO,
            ),
        ),
        (
            "over the byte ceiling",
            prove_given(&good, memory(), None, None, &small, Duration::ZERO),
        ),
        (
            "over the time bound",
            prove_given(&good, memory(), None, None, &bounds, Duration::from_secs(6)),
        ),
    ];
    for (case, answer) in cases {
        assert_eq!(answer, Err(image::Unproven), "{case}");
    }
    // Member 5: a writable byte that differs in another way is still not compared.
    let mut relocated = memory();
    relocated[0x4810] ^= 0xff;
    assert_eq!(
        prove_given(&good, relocated, None, None, &bounds, Duration::ZERO),
        Ok(0x800 + 0x2000 + 0x400),
        "a differing writable byte"
    );
}

/// Lane GDOOR ruling 2, Vesper's answer 4 (her required members on given bytes): one read-only
/// executable segment at file offset 0 that holds the ELF header, the whole program-header table,
/// the anchor's text and later read-only bytes is proved, its writable segment free to differ;
/// a differing late read-only, ELF-header, program-header or anchor-text byte is each unproven
/// on its own named assertion; a sole non-writable segment at a nonzero offset, or one that ends
/// before or inside the program-header table, is unproven; and so is an executable segment at
/// offset 0 that does not reach the anchor.
#[test]
fn the_image_proof_takes_one_read_only_executable_segment_that_holds_the_headers() {
    let bounds = image::IMAGE_BOUNDS;
    let given = Given::one_segment();
    let good = given.bytes(|_| {});
    let memory = || live(&good, &given.loads);
    assert_eq!(
        prove_given(&good, memory(), None, None, &bounds, Duration::ZERO),
        Ok(0x3400),
        "the one read-only executable segment that holds the headers"
    );
    let mut relocated = memory();
    relocated[0x4810] ^= 0xff;
    assert_eq!(
        prove_given(&good, relocated, None, None, &bounds, Duration::ZERO),
        Ok(0x3400),
        "the one segment's image with a differing writable byte"
    );
    // The late byte first: a proof that compares only the anchor's page admits it alone.
    for (case, at) in [
        ("a late read-only byte differs", 0x3300),
        ("an ELF-header byte differs", 0x08),
        ("a program-header byte differs", 0x70),
        ("an anchor-text byte differs", 0x1100),
    ] {
        let mut differs = memory();
        differs[at] ^= 1;
        assert_eq!(
            prove_given(&good, differs, None, None, &bounds, Duration::ZERO),
            Err(image::Unproven),
            "{case}"
        );
    }
    let shaped = |loads: Loads, table: usize| {
        let mut given = Given::one_segment();
        given.loads = loads;
        given.table = table;
        let file = given.bytes(|_| {});
        let memory = live(&file, &given.loads);
        (file, memory)
    };
    let writable = (1, 6, 0x3800, 0x4800, 0x200, 0x400);
    let refused = [
        (
            "a sole non-writable segment at a nonzero offset",
            shaped(vec![(1, 5, 0x1000, 0x1000, 0x2400, 0x2400), writable], 64),
        ),
        (
            "a sole non-writable segment that ends before the program-header table",
            shaped(vec![(1, 5, 0, 0, 0x3400, 0x3400), writable], 0x3500),
        ),
        (
            "a sole non-writable segment that ends inside the program-header table",
            shaped(vec![(1, 5, 0, 0, 0x3400, 0x3400), writable], 0x33c0),
        ),
        (
            "the anchor outside every compared executable segment",
            shaped(vec![(1, 5, 0, 0, 0x1080, 0x1080), writable], 64),
        ),
        (
            "a sole non-writable segment one byte short of the program-header table's end",
            shaped(
                vec![(1, 5, 0, 0, 0x3400, 0x3400), writable],
                0x3400 - 2 * 56 + 1,
            ),
        ),
    ];
    let (file, memory) = shaped(
        vec![(1, 5, 0, 0, 0x3400, 0x3400), writable],
        0x3400 - 2 * 56,
    );
    assert_eq!(
        prove_given(&file, memory, None, None, &bounds, Duration::ZERO),
        Ok(0x3400),
        "a sole non-writable segment that ends exactly at the program-header table's end"
    );
    for (case, (file, memory)) in refused {
        assert_eq!(
            prove_given(&file, memory, None, None, &bounds, Duration::ZERO),
            Err(image::Unproven),
            "{case}"
        );
    }
}

/// 3b step 2 on given `maps`: the one private, executable, file-backed mapping that holds the
/// anchor; every other shape is unproven.
#[test]
fn the_anchor_mapping_is_one_private_executable_file_backed_line() {
    let bounds = image::IMAGE_BOUNDS;
    let at = 0x1100_u64;
    let line =
        |perms: &str, inode: &str| format!("1000-3000 {perms} 00001000 fd:01 {inode} /x y\n");
    let ok = format!("0-1000 r--p 00000000 fd:01 7 /x\n{}", line("r-xp", "7"));
    let found = image::anchor_mapping(ok.as_bytes(), at, &bounds).unwrap();
    assert_eq!(
        (
            found.start,
            found.end,
            found.offset,
            found.device,
            found.inode
        ),
        (0x1000, 0x3000, 0x1000, (0xfd, 1), 7)
    );
    let cases: Vec<(&str, String, image::ImageBounds)> = vec![
        (
            "no line holds it",
            "0-1000 r-xp 00000000 fd:01 7 /x\n".to_owned(),
            bounds,
        ),
        (
            "two lines hold it",
            format!("{ok}1000-2000 r-xp 00000000 fd:01 7 /x\n"),
            bounds,
        ),
        ("not executable", line("r--p", "7"), bounds),
        ("shared", line("r-xs", "7"), bounds),
        ("anonymous", line("r-xp", "0"), bounds),
        (
            "a malformed line elsewhere",
            format!("{ok}zz-1 r--p 0 0:0 0\n"),
            bounds,
        ),
        ("no final line feed", ok.trim_end().to_owned(), bounds),
        (
            "over the byte bound",
            ok.clone(),
            image::ImageBounds {
                maps_bytes: 10,
                ..bounds
            },
        ),
        (
            "over the line bound",
            ok.clone(),
            image::ImageBounds {
                maps_lines: 1,
                ..bounds
            },
        ),
    ];
    for (case, maps, bounds) in cases {
        assert_eq!(
            image::anchor_mapping(maps.as_bytes(), at, &bounds),
            Err(image::Unproven),
            "{case}"
        );
    }
}
