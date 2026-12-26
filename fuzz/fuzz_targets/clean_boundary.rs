// Lane PDOOR of 0.11.2 (ruling 5, A3.5; Vesper's answer 5 on the lane's custody plan, section 6):
// the targets whose inputs reach a child-producing library call (`judge_patch`, `journal_recover`)
// check once, at the target's initialisation and before any input, that this process holds no
// inheritable descriptor above 2, by the typed reading the libraries' own refusal makes
// (`deep_diff_forge_core::descriptors::inheritable`). A found descriptor or an uncertain reading
// ends the run loudly with one fixed message, so CI classifies it as the harness's, not as a crash
// the fuzzer found; malformed inputs and ordinary product errors keep their own handling. Then,
// once per process, a target writes `FUZZ-SUBSTANTIVE target=<name>` on standard error when an
// input reaches its substantive assertions: `scripts/fuzz_target.sh` requires that line, so a
// green run that only met a refusal is not evidence. Not a target of its own: included by
// `#[path]`.
use std::sync::atomic::{AtomicBool, Ordering};

/// The one message of a harness that could not establish a clean child boundary.
pub const UNCLEAN: &str = "fuzz harness could not establish a clean child boundary";

/// Panic with [`UNCLEAN`] unless this process holds no inheritable descriptor above 2 (Linux; off
/// Linux there is no reading, and the libraries refuse no call for it).
pub fn require_clean() {
    #[cfg(target_os = "linux")]
    match deep_diff_forge_core::descriptors::inheritable(
        deep_diff_forge_core::descriptors::Mode::ConcurrentSpawn,
    ) {
        Ok(found) if found.is_empty() => {}
        Ok(_) | Err(_) => panic!("{UNCLEAN}"),
    }
}

static REACHED: AtomicBool = AtomicBool::new(false);

/// Write `FUZZ-SUBSTANTIVE target=<target>` on standard error, once per process.
pub fn reached(target: &str) {
    if !REACHED.swap(true, Ordering::Relaxed) {
        eprintln!("FUZZ-SUBSTANTIVE target={target}");
    }
}
