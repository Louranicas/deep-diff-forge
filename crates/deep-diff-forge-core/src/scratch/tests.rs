//! The members of [`super`] that need no file system: what is one name, and how a listing reads
//! past an entry that cannot be read (lane PIDX C2, Vesper's answer 6, S1). The members that make
//! directories are in `crates/deep-diff-forge-cli/tests/held_directory.rs`, which has the
//! workspace's self-removing scratch directories.

use super::{names_read, one_name};
use nix::errno::Errno;
use std::ffi::OsString;
use std::path::Path;

#[test]
fn only_exactly_one_name_is_taken_and_the_rest_is_refused_before_any_call() {
    for name in [
        "key",
        ".gitignore",
        "tmp-r0123456789abcdef",
        "a.b.partial",
        "..x",
        "x..",
    ] {
        assert!(one_name(Path::new(name)).is_ok(), "{name:?} is one name");
    }
    for name in [
        "", ".", "..", "/", "/etc", "/tmp/x", "a/b", "a/", "./a", "a/.", "../a", "x\0y",
    ] {
        let refused = one_name(Path::new(name)).expect_err(name);
        assert_eq!(
            refused.kind(),
            std::io::ErrorKind::InvalidInput,
            "{name:?} is refused as not one name"
        );
    }
}

fn read(names: &[Result<&str, Errno>], most: usize) -> Vec<OsString> {
    names_read(
        names
            .iter()
            .map(|entry| entry.map(|name| name.as_bytes().to_vec())),
        most,
    )
}

#[test]
fn a_listing_passes_over_an_entry_that_cannot_be_read_and_takes_the_later_names() {
    let got = read(
        &[
            Ok("."),
            Ok(".gitignore.0123456789abcdef.partial"),
            Err(Errno::EIO),
            Ok(".."),
            // a second, different error (one that nix names on Linux and macOS alike): names_read
            // has one arm for every error
            Err(Errno::EOVERFLOW),
            Ok(".gitignore.fedcba9876543210.partial"),
        ],
        4096,
    );
    assert_eq!(
        got,
        [
            ".gitignore.0123456789abcdef.partial",
            ".gitignore.fedcba9876543210.partial"
        ]
        .map(OsString::from)
    );
}

#[test]
fn a_listing_stops_after_its_bound_of_names_read_without_error() {
    // errors do not count against the bound of names read: four names are taken past three
    // errors
    let got = read(
        &[
            Ok("a"),
            Err(Errno::EIO),
            Ok("b"),
            Err(Errno::EIO),
            Ok("c"),
            Err(Errno::EIO),
            Ok("d"),
            Ok("e"),
        ],
        4,
    );
    assert_eq!(got, ["a", "b", "c", "d"].map(OsString::from));
}

#[test]
fn a_listing_that_keeps_failing_ends() {
    // an endless stream of failures ends after the bound, with what was read
    let failing = std::iter::once(Ok(b"a".to_vec())).chain(std::iter::repeat(Err(Errno::EIO)));
    assert_eq!(names_read(failing, 16), [OsString::from("a")]);
}
