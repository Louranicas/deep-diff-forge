//! Builds the testkit's canary (`canary/canary.rs`, lane GDOOR ruling 1, Part L) with the
//! compiler Cargo names, for the target being built, into `OUT_DIR`; its path is the testkit's
//! [`CANARY`] (`DDF_TESTKIT_CANARY`).

use std::path::Path;

#[expect(
    clippy::disallowed_methods,
    reason = "build script: Cargo passes RUSTC, TARGET and OUT_DIR through the environment, and \
              the canary is built by the compiler it names"
)]
fn main() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("canary/canary.rs");
    println!("cargo:rerun-if-changed=canary/canary.rs");
    let out = Path::new(&std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("ddf-canary");
    let rustc = std::env::var_os("RUSTC").expect("RUSTC");
    let target = std::env::var("TARGET").expect("TARGET");
    let status = std::process::Command::new(rustc)
        .args([
            "--edition",
            "2024",
            "--crate-name",
            "ddf_canary",
            "-O",
            "--target",
        ])
        .arg(&target)
        .arg("-o")
        .arg(&out)
        .arg(&source)
        .status()
        .expect("start the compiler for the canary");
    assert!(status.success(), "the canary did not build");
    println!("cargo:rustc-env=DDF_TESTKIT_CANARY={}", out.display());
}
