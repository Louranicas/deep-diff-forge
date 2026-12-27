//! Bounded waits for this crate's tests (lane S1 of 0.11.2). A test that waits for a thread, a
//! line or a loop without a bound hangs under a fault instead of failing: lane T3b's plant of an
//! engine per connection held `inspect`'s test past 900 s, and a mutation run stalls there. Each
//! wait here ends at its bound and fails with a sentence naming what did not happen.

use std::io::BufRead;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::Duration;

/// How long a test waits for what correct code does at once or within its own shorter limits.
pub(crate) const BOUND: Duration = Duration::from_secs(10);

/// How many pages a test follows by `next_cursor` before it calls the paging endless.
pub(crate) const MAX_PAGES: usize = 100_000;

/// Join `handle`, failing the test rather than hanging it when the thread never finishes (as
/// under a mutant that never stops serving): after [`BOUND`] the join is an error, like a thread
/// that panicked.
pub(crate) fn joined<T>(handle: thread::JoinHandle<T>) -> thread::Result<T> {
    if wait_until(|| handle.is_finished(), BOUND) {
        return handle.join();
    }
    Err(Box::new("the thread did not finish within 10 s"))
}

/// The value of the thread `handle`, or its panic; `None` when it is still running after `bound`.
pub(crate) fn joined_within<T>(
    handle: thread::JoinHandle<T>,
    bound: Duration,
) -> Option<thread::Result<T>> {
    wait_until(|| handle.is_finished(), bound).then(|| handle.join())
}

/// The value of the thread `handle`; the test fails with "`what` did not happen within `bound`"
/// when the thread is still running then, and with the thread's own panic when it panicked.
pub(crate) fn finished<T>(handle: thread::JoinHandle<T>, bound: Duration, what: &str) -> T {
    assert!(
        wait_until(|| handle.is_finished(), bound),
        "{what} did not happen within {bound:?}"
    );
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Run `body` on a thread of its own and return its value: for a wait that cannot be bounded
/// where it is (a scoped thread, whose scope joins it, or a call that takes no deadline). The
/// test fails with "`what` did not happen within `bound`" when `body` has not returned by then,
/// leaving the stuck thread behind, and with `body`'s own panic when it panicked.
pub(crate) fn within<T: Send + 'static>(
    bound: Duration,
    what: &str,
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    let handle = thread::spawn(body);
    assert!(
        wait_until(|| handle.is_finished(), bound),
        "{what} did not happen within {bound:?}"
    );
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Whether `done` became true within `bound`, polled every thousandth of it.
fn wait_until(done: impl Fn() -> bool, bound: Duration) -> bool {
    for _ in 0..1000 {
        if done() {
            return true;
        }
        thread::park_timeout(bound / 1000);
    }
    done()
}

/// Bound the reads of `stream` by [`BOUND`]. macOS refuses the timeout with EINVAL once the peer
/// has closed; reads then cannot block, so that refusal is not an error.
pub(crate) fn bound_reads(stream: &UnixStream) {
    if let Err(err) = stream.set_read_timeout(Some(BOUND))
        && err.raw_os_error() != Some(rustix::io::Errno::INVAL.raw_os_error())
    {
        panic!("could not bound the test's reads: {err}");
    }
}

/// The next line of `reader`, whose stream's reads are bounded ([`bound_reads`]); the test fails
/// with "`what` did not arrive" and the read's error when no line came within the bound.
pub(crate) fn line(reader: &mut impl BufRead, what: &str) -> String {
    let mut line = String::new();
    if let Err(err) = reader.read_line(&mut line) {
        panic!("{what} did not arrive within {BOUND:?}: {err} (read {line:?})");
    }
    line
}
