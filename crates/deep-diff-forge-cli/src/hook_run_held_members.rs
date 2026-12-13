//! Members of lane PIDX (C2) for the hooks' use of the held directories: kept out of
//! `hook_run.rs`'s `tests` module, which another lane edits beside this one.

use super::{At, publish_ignore, write_ignore};
use std::path::Path;

/// Vesper's answer 6, S1 (register KI-416): the stale `.gitignore.<hex>.partial` names are
/// looked for in the directory held open, not at its name. Here the state directory's name is
/// given to another directory after it was opened: a matching partial only in the one now at the
/// name is removed from neither, and the stale partial in the held directory is found and removed.
/// (0.11.1 and 0.11.2 listed the directory by its name: they looked in the one now at the name,
/// removed nothing from it, and left the held directory's stale partial.)
#[test]
fn the_stale_partials_are_looked_for_in_the_held_directory_not_at_its_name() {
    let scratch = deep_diff_forge_testkit::Scratch::new("hook-ignore-held-listing");
    let dir = scratch.join("hooks");
    std::fs::create_dir(&dir).unwrap();
    let at = At::open(&dir, false).unwrap();
    let in_held = ".gitignore.0123456789abcdef.partial";
    let in_replacement = ".gitignore.fedcba9876543210.partial";
    std::fs::write(dir.join(in_held), "").unwrap();
    let moved = scratch.join("hooks-moved");
    std::fs::rename(&dir, &moved).unwrap();
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(in_replacement), "").unwrap();
    publish_ignore(&at, || {}, write_ignore).unwrap();
    assert!(
        moved.join(".gitignore").is_file(),
        "(control) the .gitignore was not made in the held directory"
    );
    assert!(
        !moved.join(in_held).exists(),
        "the stale partial in the held directory was not found: the directory was listed by its name"
    );
    assert!(
        dir.join(in_replacement).is_file(),
        "a partial in the directory now at the name was removed"
    );
    assert!(
        !dir.join(".gitignore").exists() && !moved.join(in_replacement).exists(),
        "something was written into the directory now at the name, or the held one got its partial"
    );
}

/// The sweep removes only the names of the hooks' partial form that are not directories: a
/// directory of that form and the near-miss names are kept as they are, and a symbolic link of
/// that form is removed as a name, never what it names (as before lane PIDX C2). The upper-case
/// near-miss uses letters no other name here uses: on a file system that folds case (macOS by
/// default) `AAAA…` would be the same file as the lower-case partial written before it.
#[test]
fn the_sweep_removes_only_partial_files_of_the_hooks_form() {
    let scratch = deep_diff_forge_testkit::Scratch::new("hook-ignore-sweep-form");
    let dir = scratch.join("hooks");
    std::fs::create_dir(&dir).unwrap();
    let at = At::open(&dir, false).unwrap();
    std::fs::write(dir.join(".gitignore.aaaaaaaaaaaaaaaa.partial"), "").unwrap();
    std::fs::create_dir(dir.join(".gitignore.bbbbbbbbbbbbbbbb.partial")).unwrap();
    std::fs::write(dir.join(".gitignore.DDDDDDDDDDDDDDDD.partial"), "").unwrap();
    std::fs::write(dir.join(".gitignore.aaaaaaaaaaaaaaa.partial"), "").unwrap();
    let elsewhere = scratch.join("elsewhere");
    std::fs::write(&elsewhere, "kept").unwrap();
    std::os::unix::fs::symlink(&elsewhere, dir.join(".gitignore.cccccccccccccccc.partial"))
        .unwrap();
    publish_ignore(&at, || {}, write_ignore).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            ".gitignore",
            ".gitignore.DDDDDDDDDDDDDDDD.partial",
            ".gitignore.aaaaaaaaaaaaaaa.partial",
            ".gitignore.bbbbbbbbbbbbbbbb.partial",
        ]
    );
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "kept");
    assert!(
        Path::new(&dir)
            .join(".gitignore.bbbbbbbbbbbbbbbb.partial")
            .is_dir()
    );
}
