#![no_main]
// DDF slice D: in-process fuzz of the `deep-diff-forge mcp` stdio loop (framing, both protocol
// eras, tool calls), compiled from the CLI's own module source.
// Design/status: docs/ROADMAP.md#status-2026-10-26 and docs/API_AND_IPC.md.
use libfuzzer_sys::fuzz_target;

#[cfg(unix)]
#[expect(
    dead_code,
    reason = "stdio_mcp fuzzes the stdio loop only; stub UDS budget types referenced by mcp.rs"
)]
mod mcp_uds {
    use std::sync::Arc;
    pub(crate) const PEER_SATURATED_CODE: i64 = 8;
    pub(crate) struct ListenerByteBudget;
    pub(crate) struct BytePermit;
    pub(crate) struct WorkPermit;
    impl ListenerByteBudget {
        pub(crate) fn new_permit(self: &Arc<Self>) -> BytePermit {
            BytePermit
        }
        pub(crate) fn try_acquire_work(self: &Arc<Self>) -> Option<WorkPermit> {
            Some(WorkPermit)
        }
    }
    impl BytePermit {
        pub(crate) fn try_grow(&mut self, _delta: usize) -> Result<(), ()> {
            Ok(())
        }
        pub(crate) fn release_all(&mut self) {}
    }
}

#[expect(
    dead_code,
    reason = "the fuzz target drives only the stdio loop of the CLI module"
)]
#[path = "../../crates/deep-diff-forge-cli/src/mcp.rs"]
mod mcp;
#[path = "stdio_invariants.rs"]
mod stdio_invariants;

fuzz_target!(|data: &[u8]| {
    if data.len() > 256 * 1024 {
        return;
    }
    let Some((cap, input)) = stdio_invariants::cap_and_input(data, mcp::LINE_CAP) else {
        return;
    };
    let mut output = Vec::new();
    mcp::serve_with(&mut &input[..], &mut output, cap).expect("in-memory stdio cannot fail");
    let responses = stdio_invariants::check_responses(&output);
    assert!(
        responses <= stdio_invariants::line_count(input),
        "at most one response per input line"
    );
});
