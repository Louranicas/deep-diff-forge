//! Lane PIDX, C2 (Vesper's answer 5): `deep_diff_forge_core::scratch` is an opt-in surface. The
//! core crate's default features do not include `workspace-internal`, the module is compiled only
//! under it and hidden from the generated documentation, the three crates of the workspace that use
//! it (command-line, patch, daemon) ask for it by name, and core's `nix` use is the pinned version
//! with `signal` and `dir` alone. Read from the manifests and the source, as they are committed.

use std::path::{Path, PathBuf};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(workspace().join(relative))
        .unwrap_or_else(|e| panic!("{relative}: {e}"))
}

/// The lines of the TOML table `[name]` in `text`, up to the next table.
fn table<'t>(text: &'t str, name: &str) -> Vec<&'t str> {
    let header = format!("[{name}]");
    text.lines()
        .skip_while(|line| line.trim() != header)
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}

#[test]
fn the_held_directories_are_an_opt_in_surface_of_the_core_crate() {
    let core = read("crates/deep-diff-forge-core/Cargo.toml");
    assert_eq!(
        table(&core, "features"),
        ["workspace-internal = []"],
        "core's features changed: no default may name workspace-internal"
    );
    assert_eq!(
        table(&core, "dependencies"),
        [
            r#"nix = { version = "=0.32.0", default-features = false, features = ["signal", "dir"] }"#
        ],
        "core's dependencies changed: the nix use of C2 is the pinned version with signal and dir alone"
    );
    let lib = read("crates/deep-diff-forge-core/src/lib.rs");
    assert!(
        lib.contains(
            "#[cfg(feature = \"workspace-internal\")]\n#[doc(hidden)]\npub mod scratch;\n"
        ),
        "the scratch module is not compiled only under workspace-internal and hidden"
    );
    assert_eq!(lib.matches("mod scratch").count(), 1);
    for user in ["cli", "patch", "daemon"] {
        let manifest = read(&format!("crates/deep-diff-forge-{user}/Cargo.toml"));
        assert!(
            manifest.lines().any(|line| line.trim()
                == r#"deep-diff-forge-core = { workspace = true, features = ["workspace-internal"] }"#),
            "the {user} crate does not ask for workspace-internal by name"
        );
    }
}
