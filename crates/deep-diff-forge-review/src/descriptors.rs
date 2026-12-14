// Review council: the inherited-descriptor check every child-program door of the council makes on Linux (lane GDOOR, KI-457).
// Design/status: SECURITY.md ("Council child programs.")
//! The council's use of the shared descriptor reading (`deep_diff_forge_core::descriptors`; lane
//! GDOOR of 0.11.2, register KI-457): its two refusal lines (Vesper's answer 1, section 3) and
//! the check a child-program door makes immediately before it makes its child's command.
use deep_diff_forge_core::descriptors::{Mode, Uncertain};
use std::os::fd::RawFd;

/// The one line a child-program door gets when this process holds a descriptor above 2 that is
/// open across `exec` (Vesper's answer 2 on lane GDOOR, section 3, Astra's A-M3).
pub(crate) const FOUND: &str = "council: an inheritable descriptor was found outside standard input, output and error; the requested child was not started";
/// The one line a child-program door gets when the reading is uncertain (Vesper's answer 2 on
/// lane GDOOR, section 3, Astra's A-M3). The CLI's own first reading has its own line
/// (`cli::ENTRY_UNCERTAIN`).
pub(crate) const UNCERTAIN: &str = "council: inherited descriptors could not be checked completely; the requested child was not started";

/// The inheritable descriptors above 2 this process holds now: one complete reading
/// (`deep_diff_forge_core::descriptors::inheritable`) by the rule of `mode`: the CLI door's two
/// readings are [`Mode::EntryStrict`], every child-program door's is [`Mode::ConcurrentSpawn`]
/// (Vesper's answer 1 on lane PDOOR's question, section 1).
///
/// # Errors
/// [`Uncertain`] for every error of the reading but the one `mode` names.
pub(crate) fn inheritable(mode: Mode) -> Result<Vec<RawFd>, Uncertain> {
    #[cfg(test)]
    {
        testing::reached();
        testing::read_in(mode);
        if let Some(fault) = testing::fault() {
            return Err(fault);
        }
    }
    deep_diff_forge_core::descriptors::inheritable(mode)
}

/// The check of a child-program door: none when this process holds no inheritable descriptor
/// above 2; [`FOUND`] when it holds one; [`UNCERTAIN`] when the reading did not complete.
///
/// # Errors
/// The refusal, as [`crate::ReviewFailure`].
pub(crate) fn refuse_inheritable() -> crate::Result<()> {
    match inheritable(Mode::ConcurrentSpawn) {
        Ok(found) if found.is_empty() => Ok(()),
        Ok(_) => Err(crate::ReviewFailure(FOUND.into())),
        Err(_) => Err(crate::ReviewFailure(UNCERTAIN.into())),
    }
}

/// What the council's tests of a door share: a real reading in a test binary runs only in a test
/// re-run alone in its own child process (Vesper's answer 0, D8), where no other test opens or
/// closes a descriptor while it reads; and a fault this thread's next reading answers with (the
/// reading's own faults, at their places, are the shared crate's members).
#[cfg(test)]
pub(crate) mod testing {
    use deep_diff_forge_core::descriptors::{Mode, Uncertain};
    use std::cell::{Cell, RefCell};
    thread_local! {
        static FAULT: Cell<Option<Uncertain>> = const { Cell::new(None) };
        static MODES: RefCell<Vec<Mode>> = const { RefCell::new(Vec::new()) };
    }
    /// A reading on this thread is made in `mode`.
    pub(super) fn read_in(mode: Mode) {
        MODES.with_borrow_mut(|modes| modes.push(mode));
    }
    /// The modes of this thread's readings since the last call, in order, taken.
    pub(crate) fn modes() -> Vec<Mode> {
        MODES.take()
    }
    /// Panic unless this process is a test's clean re-run: a test that reaches a child-program
    /// door starts with [`crate::clean_rerun!`] or runs in a re-run of its own.
    pub(crate) fn reached() {
        assert!(
            crate::child_programs_testing::in_rerun(),
            "a test reached a child-program door outside its clean re-run: start it with `clean_rerun!`"
        );
    }
    /// The fault this thread's next reading answers with, taken: one reading only.
    pub(super) fn fault() -> Option<Uncertain> {
        FAULT.take()
    }
    /// Run `f` with the next reading on this thread answering `fault`.
    pub(crate) fn with_fault<T>(fault: Uncertain, f: impl FnOnce() -> T) -> T {
        struct Restore(Option<Uncertain>);
        impl Drop for Restore {
            fn drop(&mut self) {
                FAULT.set(self.0);
            }
        }
        let _restore = Restore(FAULT.replace(Some(fault)));
        f()
    }
    /// The member of one child-program door or entry point (lane GDOOR; Vesper's answer 0,
    /// section 4, items 4 and 5, and section 2, D5), in a clean re-run: beside an inheritable pipe
    /// `call` refuses with [`super::FOUND`], and on each fault of the reading with
    /// [`super::UNCERTAIN`]; each time `reached` (did a child start, or a command get made) stays
    /// false and `unchanged` holds (no result or job artifact). Beside a close-on-exec pipe only,
    /// `call` is not refused by the reading and `reached` turns true (the clean control).
    pub(crate) fn door_member(
        place: &str,
        mut call: impl FnMut() -> Result<(), String>,
        reached: impl Fn() -> bool,
        unchanged: impl Fn(),
    ) {
        let refused = |answer: Result<(), String>, line: &str, case: &str| {
            assert_eq!(answer, Err(line.to_owned()), "{place}: {case}");
            assert!(!reached(), "{place}: {case}: a child was started");
            unchanged();
        };
        let (read, write) = nix::unistd::pipe().unwrap();
        modes();
        refused(call(), super::FOUND, "an inheritable pipe");
        assert_eq!(
            modes(),
            [Mode::ConcurrentSpawn],
            "{place}: a child-program door's reading is the concurrent one"
        );
        drop((read, write));
        for kind in EVERY {
            refused(
                with_fault(kind, &mut call),
                super::UNCERTAIN,
                &format!("the fault {kind:?}"),
            );
        }
        let cloexec = std::io::pipe().unwrap();
        let answer = call();
        assert!(
            !matches!(&answer, Err(words) if words == super::FOUND || words == super::UNCERTAIN),
            "{place}: the clean control was refused: {answer:?}"
        );
        assert!(reached(), "{place}: the clean control started no child");
        drop(cloexec);
    }
    /// Every kind of [`Uncertain`].
    pub(crate) const EVERY: [Uncertain; 6] = [
        Uncertain::Directory,
        Uncertain::Entry,
        Uncertain::Name,
        Uncertain::Record,
        Uncertain::Flags,
        Uncertain::Bound,
    ];
}

/// Lane GDOOR (KI-457; Vesper's answer 1, section 3, and answer 0, section 4, item 1): the
/// council's two lines, exact and naming no descriptor.
#[cfg(test)]
mod tests {
    use super::{FOUND, UNCERTAIN, testing};
    use nix::fcntl::OFlag;
    use std::os::fd::AsRawFd as _;

    /// The two lines, exact; neither names a descriptor number, target, identity or kind.
    #[test]
    fn the_refusal_lines_are_exact_and_name_no_descriptor() {
        assert_eq!(
            FOUND,
            "council: an inheritable descriptor was found outside standard input, output and error; the requested child was not started"
        );
        assert_eq!(
            UNCERTAIN,
            "council: inherited descriptors could not be checked completely; the requested child was not started"
        );
        for words in [FOUND, UNCERTAIN] {
            assert!(!words.bytes().any(|b| b.is_ascii_digit()), "{words}");
            for kind in ["pipe", "socket", "anon_inode", "/", "inode"] {
                assert!(!words.contains(kind), "{words}: {kind}");
            }
        }
    }

    /// In a clean re-run: nothing is refused in a clean process or beside a close-on-exec pipe
    /// (D5); an inheritable pipe and an inheritable file are refused with [`FOUND`], which names
    /// neither their numbers nor the file's path; each fault is [`UNCERTAIN`].
    #[test]
    #[cfg(target_os = "linux")]
    fn a_door_refuses_an_inheritable_descriptor_with_the_one_line() {
        crate::clean_rerun!(a_door_refuses_an_inheritable_descriptor_with_the_one_line);
        assert!(super::refuse_inheritable().is_ok(), "a clean re-run");
        let cloexec = std::io::pipe().unwrap();
        assert!(super::refuse_inheritable().is_ok(), "a close-on-exec pipe");
        let scratch = deep_diff_forge_testkit::Scratch::new("gdoor-door-line");
        let path = scratch.path().join("gdoor-canary-file");
        std::fs::write(&path, "canary").unwrap();
        let (read, write) = nix::unistd::pipe().unwrap();
        let file = nix::fcntl::open(&path, OFlag::O_RDONLY, nix::sys::stat::Mode::empty()).unwrap();
        match super::refuse_inheritable() {
            Err(crate::ReviewFailure(words)) => {
                assert_eq!(words, FOUND);
                for number in [read.as_raw_fd(), write.as_raw_fd(), file.as_raw_fd()] {
                    assert!(!words.contains(&number.to_string()), "{words}");
                }
                assert!(!words.contains("gdoor-canary"), "{words}");
            }
            Ok(()) => panic!("an inheritable pipe and file were admitted"),
        }
        drop((read, write, file));
        for kind in testing::EVERY {
            match testing::with_fault(kind, super::refuse_inheritable) {
                Err(crate::ReviewFailure(words)) => assert_eq!(words, UNCERTAIN, "{kind:?}"),
                Ok(()) => panic!("{kind:?} was admitted"),
            }
        }
        assert!(super::refuse_inheritable().is_ok(), "after the close");
        drop(cloexec);
    }
}
