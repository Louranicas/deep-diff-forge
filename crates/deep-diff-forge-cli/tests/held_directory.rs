//! Lane PIDX, C2 (ruling 7 and 8; Vesper's answers 5 and 6): the held directories of
//! `deep_diff_forge_core::scratch`, which the hooks use since C2 and the servers' reads will use.
//! Members: no operation on a name takes what is not exactly one name, and nothing outside the
//! held directory is touched by one that is refused; the typed read (a file that is not regular
//! gives nothing to read with; a regular one is read within its bound, and one that grew after it
//! was classified is not taken); the lock file is opened create-or-open, never through a link and
//! never emptied; a listing is of the held directory after its name names another; a made
//! directory is removed through the directory it was made in, and its name is checked against it.
#![cfg(unix)]

use deep_diff_forge_core::scratch::{
    ChildRead, HeldDir, MadeDir, ReadFailure, RegularRead, classify_for_reading,
};
use deep_diff_forge_testkit::Scratch;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

/// A scratch directory with a held directory `held` and a directory `outside` beside it that
/// holds the file `kept`.
fn fixture(label: &str) -> (Scratch, PathBuf, PathBuf, HeldDir) {
    let scratch = Scratch::new(label);
    let held = scratch.join("held");
    let outside = scratch.join("outside");
    std::fs::create_dir(&held).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("kept"), "kept").unwrap();
    let dir = HeldDir::open_refusing_final_link(&held).unwrap();
    (scratch, held, outside, dir)
}

fn invalid_input<T: std::fmt::Debug>(what: &str, name: &Path, result: std::io::Result<T>) {
    let shown = name.as_os_str().as_encoded_bytes();
    let error = result.expect_err(&format!("{what} took {shown:?}"));
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::InvalidInput,
        "{what} of {shown:?} was not refused as not one name: {error}"
    );
}

/// Vesper's answer 5, conditions 5 and 7: every operation on a name refuses an absolute path, an
/// empty name, `.`, `..`, a name with a `/` and a NUL byte before any system call, and nothing
/// outside the held directory is made, opened for writing, moved, linked or removed by one.
#[test]
fn no_operation_on_a_name_takes_what_is_not_exactly_one_name() {
    let (scratch, held, outside, dir) = fixture("held-one-name");
    std::fs::write(held.join("here"), "here").unwrap();
    let names: Vec<PathBuf> = vec![
        outside.join("kept"),
        outside.join("new"),
        outside.clone(),
        PathBuf::from(""),
        PathBuf::from("."),
        PathBuf::from(".."),
        PathBuf::from("../outside/kept"),
        PathBuf::from("sub/x"),
        PathBuf::from("here/"),
        PathBuf::from("./here"),
        PathBuf::from("x\0y"),
    ];
    let here = Path::new("here");
    for name in &names {
        invalid_input("open_child_dir", name, dir.open_child_dir(name));
        invalid_input("make_private_dir", name, dir.make_private_dir(name));
        invalid_input(
            "create_new_private_file",
            name,
            dir.create_new_private_file(name),
        );
        invalid_input(
            "open_child_for_reading",
            name,
            dir.open_child_for_reading(name),
        );
        invalid_input(
            "open_or_create_lock_file",
            name,
            dir.open_or_create_lock_file(name),
        );
        invalid_input("rename_within (from)", name, dir.rename_within(name, here));
        invalid_input("rename_within (to)", name, dir.rename_within(here, name));
        invalid_input(
            "link_within (from)",
            name,
            dir.link_within(name, Path::new("x")),
        );
        invalid_input("link_within (to)", name, dir.link_within(here, name));
        invalid_input("remove_file", name, dir.remove_file(name));
        invalid_input("child_identity", name, dir.child_identity(name));
        // (lane CARRY of 0.11.3, Q-V2: the capability probe's scratch operations)
        invalid_input("remove_child_tree", name, dir.remove_child_tree(name));
        invalid_input("child_tree_bytes", name, dir.child_tree_bytes(name));
        invalid_input(
            "move_child_modified_forward",
            name,
            dir.move_child_modified_forward(name, std::time::Duration::from_secs(7)),
        );
        assert!(
            dir.has_child(name),
            "{:?}, not one name, counts as standing",
            name.as_os_str().as_encoded_bytes()
        );
    }
    assert_eq!(
        std::fs::read_to_string(outside.join("kept")).unwrap(),
        "kept"
    );
    assert!(!outside.join("new").exists(), "a name outside was made");
    let mut left: Vec<String> = std::fs::read_dir(&held)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["here"], "the held directory changed");
    assert_eq!(std::fs::read_to_string(held.join("here")).unwrap(), "here");
    // (control) one name is taken by each
    dir.make_private_dir(Path::new("sub")).unwrap();
    dir.open_child_dir(Path::new("sub")).unwrap();
    drop(dir.create_new_private_file(Path::new("new")).unwrap());
    dir.link_within(Path::new("new"), Path::new("linked"))
        .unwrap();
    dir.rename_within(Path::new("linked"), Path::new("moved"))
        .unwrap();
    dir.remove_file(Path::new("moved")).unwrap();
    assert!(dir.child_identity(Path::new("new")).is_ok());
    assert!(!dir.has_child(Path::new("moved")));
    let then = std::fs::symlink_metadata(held.join("new"))
        .unwrap()
        .modified()
        .unwrap();
    dir.move_child_modified_forward(Path::new("new"), std::time::Duration::from_secs(7))
        .unwrap();
    assert_eq!(
        std::fs::symlink_metadata(held.join("new"))
            .unwrap()
            .modified()
            .unwrap(),
        then + std::time::Duration::from_secs(7)
    );
    std::fs::write(held.join("sub").join("five"), "12345").unwrap();
    assert_eq!(dir.child_tree_bytes(Path::new("sub")).unwrap(), 5);
    dir.remove_child_tree(Path::new("sub")).unwrap();
    assert!(!dir.has_child(Path::new("sub")));
    drop(scratch);
}

fn regular(read: std::io::Result<ChildRead>) -> RegularRead {
    match read {
        Ok(ChildRead::Regular(read)) => read,
        other => panic!("not a regular file to read: {other:?}"),
    }
}

/// Vesper's answer 6, S2: what is not a regular file gives nothing to read with; a regular file
/// is read only within the bound asked for, and only as long as it was when it was classified.
#[test]
fn a_read_is_classified_first_and_bounded() {
    let (_scratch, held, outside, dir) = fixture("held-read");
    std::fs::write(held.join("key"), [7_u8; 32]).unwrap();
    std::fs::write(held.join("short"), [7_u8; 31]).unwrap();
    std::fs::write(held.join("text"), "a state").unwrap();
    std::fs::create_dir(held.join("dir")).unwrap();
    nix::unistd::mkfifo(&held.join("fifo"), nix::sys::stat::Mode::S_IRWXU).unwrap();
    std::os::unix::fs::symlink(outside.join("kept"), held.join("link")).unwrap();

    let key = regular(dir.open_child_for_reading(Path::new("key")));
    assert_eq!(key.length(), 32);
    assert_eq!(key.read_exact_length(32).unwrap(), [7_u8; 32]);
    assert!(matches!(
        regular(dir.open_child_for_reading(Path::new("short"))).read_exact_length(32),
        Err(ReadFailure::WrongLength { length: 31 })
    ));
    assert_eq!(
        regular(dir.open_child_for_reading(Path::new("text")))
            .read_text_at_most(7)
            .unwrap(),
        "a state"
    );
    assert!(matches!(
        regular(dir.open_child_for_reading(Path::new("text"))).read_text_at_most(6),
        Err(ReadFailure::TooLarge { length: 7 })
    ));
    for name in ["dir", "fifo"] {
        assert!(
            matches!(
                dir.open_child_for_reading(Path::new(name)),
                Ok(ChildRead::NotRegular(_))
            ),
            "{name} was not classified as not regular"
        );
    }
    // a link at the name is not followed; nothing there is not found
    let link = dir.open_child_for_reading(Path::new("link")).unwrap_err();
    assert_eq!(link.raw_os_error(), Some(nix::libc::ELOOP), "{link}");
    let gone = dir.open_child_for_reading(Path::new("gone")).unwrap_err();
    assert_eq!(gone.kind(), std::io::ErrorKind::NotFound);
    std::fs::remove_file(held.join("fifo")).unwrap();
}

/// Vesper's answer 6, S2, the growth member: a file that grows between its classification and
/// its read is not taken, and what came after the length it had then is not read into the
/// answer; one that became shorter is read short (as before) where the bound is a maximum, and
/// fails where it is exact.
#[test]
fn a_file_that_grows_after_it_was_classified_is_not_taken() {
    let (_scratch, held, _outside, dir) = fixture("held-growth");
    let grow = |name: &str, bytes: &[u8]| {
        std::fs::OpenOptions::new()
            .append(true)
            .open(held.join(name))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    };
    std::fs::write(held.join("state"), "{}").unwrap();
    let read = regular(dir.open_child_for_reading(Path::new("state")));
    grow("state", &vec![b'x'; 1 << 20]);
    assert!(
        matches!(
            read.read_text_at_most(64),
            Err(ReadFailure::ChangedOrLonger)
        ),
        "a state that grew after it was classified was taken"
    );
    std::fs::write(held.join("key"), [1_u8; 32]).unwrap();
    let read = regular(dir.open_child_for_reading(Path::new("key")));
    grow("key", b"more");
    assert!(
        matches!(
            read.read_exact_length(32),
            Err(ReadFailure::ChangedOrLonger)
        ),
        "a key that grew after it was classified was taken"
    );
    std::fs::write(held.join("shrinks"), "{\"a\": 1}").unwrap();
    let read = regular(dir.open_child_for_reading(Path::new("shrinks")));
    std::fs::write(held.join("shrinks"), "{}").unwrap();
    assert_eq!(read.read_text_at_most(64).unwrap(), "{}");
    std::fs::write(held.join("key"), [1_u8; 32]).unwrap();
    let read = regular(dir.open_child_for_reading(Path::new("key")));
    std::fs::write(held.join("key"), [1_u8; 31]).unwrap();
    assert!(matches!(
        read.read_exact_length(32),
        Err(ReadFailure::Io(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof
    ));
    // (control) a file the caller opened itself is classified the same way
    let opened = std::fs::File::open(held.join("key")).unwrap();
    assert!(matches!(
        classify_for_reading(opened),
        ChildRead::Regular(read) if read.length() == 31
    ));
}

/// Vesper's answer 6, S3: the session's lock file is opened write-only, made 0600 where nothing
/// is there, opened as it is where it is there (not emptied, not refused), and never through a
/// symbolic link at its name.
#[test]
fn the_lock_file_is_opened_create_or_open_and_never_through_a_link() {
    let (_scratch, held, outside, dir) = fixture("held-lock-file");
    let name = Path::new("session.lock");
    drop(dir.open_or_create_lock_file(name).unwrap());
    let mode = std::fs::metadata(held.join(name))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    std::fs::write(held.join(name), "left").unwrap();
    drop(dir.open_or_create_lock_file(name).unwrap());
    assert_eq!(std::fs::read_to_string(held.join(name)).unwrap(), "left");
    std::fs::remove_file(held.join(name)).unwrap();
    std::os::unix::fs::symlink(outside.join("made-through-link"), held.join(name)).unwrap();
    let refused = dir.open_or_create_lock_file(name).unwrap_err();
    assert_eq!(refused.raw_os_error(), Some(nix::libc::ELOOP), "{refused}");
    assert!(!outside.join("made-through-link").exists());
}

/// Vesper's answer 6, S1: a listing is of the directory held open, after its name was given to
/// another directory.
#[test]
fn a_listing_is_of_the_held_directory_after_its_name_names_another() {
    let (scratch, held, _outside, dir) = fixture("held-listing");
    std::fs::write(held.join("in-held"), "").unwrap();
    std::fs::rename(&held, scratch.join("held-moved")).unwrap();
    std::fs::create_dir(&held).unwrap();
    std::fs::write(held.join("in-replacement"), "").unwrap();
    assert_eq!(dir.list_names(16).unwrap(), ["in-held"]);
    assert!(!dir.still_named());
}

/// Vesper's answer 6, S4, and the hooks' scratch directories: a made directory is a fresh
/// directory of mode 0700 in the held directory; `still_named` says whether its path still names
/// it; it is removed through the directory it was made in when it is dropped, whatever that
/// directory's name names by then, and a directory put at its path elsewhere is not removed.
#[test]
fn a_made_directory_is_removed_through_the_directory_it_was_made_in() {
    let (scratch, held, _outside, dir) = fixture("held-made");
    let made = MadeDir::make_in(dir).unwrap();
    let path = made.path_for_exec().to_path_buf();
    assert_eq!(path.parent(), Some(held.as_path()));
    let name = path.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(name.starts_with("tmp-r") && name.len() == 21, "{name}");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(made.still_named() && made.parent_still_named());
    std::fs::write(path.join("inside"), "x").unwrap();
    let moved = scratch.join("held-moved");
    std::fs::rename(&held, &moved).unwrap();
    std::fs::create_dir_all(&path).unwrap();
    assert!(
        !made.still_named(),
        "another directory at its path was taken for it"
    );
    assert!(!made.parent_still_named());
    drop(made);
    assert!(
        !moved.join(&name).exists(),
        "the made directory was not removed through the directory it was made in"
    );
    assert!(path.is_dir(), "the directory put at its path was removed");
}

/// The directory's own lock: one holder at a time among the openings of the directory (a lock
/// is the open directory's, as `flock` gives it: two locks through one opening are one), let go
/// when its turn is dropped.
#[test]
fn the_directory_s_own_lock_has_one_holder() {
    let (_scratch, held, _outside, dir) = fixture("held-self-lock");
    let other = HeldDir::open_refusing_final_link(&held).unwrap();
    let Ok(turn) = dir.self_lock().unwrap().try_lock_self_nonblocking() else {
        // a file system with no locks on a directory: nothing more to show here
        return;
    };
    let Err((_, errno)) = other.self_lock().unwrap().try_lock_self_nonblocking() else {
        panic!("a second holder took the directory's lock");
    };
    assert_eq!(errno, nix::errno::Errno::EWOULDBLOCK);
    drop(turn);
    assert!(
        other
            .self_lock()
            .unwrap()
            .try_lock_self_nonblocking()
            .is_ok()
    );
}
