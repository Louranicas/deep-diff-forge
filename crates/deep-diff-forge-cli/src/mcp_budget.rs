//! MCP admission limits shared by the socket listener and the stdio fuzz build.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// JSON-RPC saturation error code returned when all `max_active_peers` slots, listener aggregate
/// byte budget, or concurrent in-flight work permits are exhausted.
pub(crate) const PEER_SATURATED_CODE: i64 = 8;

/// Listener-wide admission budget capping aggregate raw buffered request bytes and concurrent
/// in-flight request execution across all accepted `AF_UNIX` peers (`H-03`).
#[derive(Debug)]
pub(crate) struct ListenerByteBudget {
    max_bytes: usize,
    max_inflight_work: usize,
    in_flight_bytes: AtomicUsize,
    peak_bytes: AtomicUsize,
    in_flight_work: AtomicUsize,
    rejected_bytes: AtomicU64,
    rejected_work: AtomicU64,
}

impl ListenerByteBudget {
    /// Construct a shared listener-wide byte and in-flight work admission budget.
    #[must_use]
    pub(crate) fn new(max_bytes: usize, max_inflight_work: usize) -> Arc<Self> {
        Arc::new(Self {
            max_bytes,
            max_inflight_work,
            in_flight_bytes: AtomicUsize::new(0),
            peak_bytes: AtomicUsize::new(0),
            in_flight_work: AtomicUsize::new(0),
            rejected_bytes: AtomicU64::new(0),
            rejected_work: AtomicU64::new(0),
        })
    }

    /// Create a zero-reserved RAII [`BytePermit`] attached to this listener budget.
    #[must_use]
    pub(crate) fn new_permit(self: &Arc<Self>) -> BytePermit {
        BytePermit {
            budget: Arc::clone(self),
            reserved: 0,
        }
    }

    /// Atomically acquire one concurrent in-flight work slot, incrementing the rejection counter
    /// and returning `None` when `max_inflight_work` is already saturated.
    #[must_use]
    pub(crate) fn try_acquire_work(self: &Arc<Self>) -> Option<WorkPermit> {
        let mut cur = self.in_flight_work.load(Ordering::Acquire);
        while cur < self.max_inflight_work {
            match self.in_flight_work.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(WorkPermit {
                        budget: Arc::clone(self),
                    });
                }
                Err(next) => cur = next,
            }
        }
        self.rejected_work.fetch_add(1, Ordering::AcqRel);
        None
    }

    /// Current aggregate raw bytes reserved across all active [`BytePermit`]s.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "budget telemetry inspected by tests and future diagnostics"
        )
    )]
    #[must_use]
    pub(crate) fn in_flight_bytes(&self) -> usize {
        self.in_flight_bytes.load(Ordering::Acquire)
    }

    /// High-water mark of aggregate raw bytes reserved since listener start.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "budget telemetry inspected by tests and future diagnostics"
        )
    )]
    #[must_use]
    pub(crate) fn peak_bytes(&self) -> usize {
        self.peak_bytes.load(Ordering::Acquire)
    }

    /// Total number of raw-byte reservation attempts refused due to budget exhaustion.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "budget telemetry inspected by tests and future diagnostics"
        )
    )]
    #[must_use]
    pub(crate) fn rejected_bytes_count(&self) -> u64 {
        self.rejected_bytes.load(Ordering::Acquire)
    }

    /// Total number of in-flight work permit acquisitions refused due to saturation.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "budget telemetry inspected by tests and future diagnostics"
        )
    )]
    #[must_use]
    pub(crate) fn rejected_work_count(&self) -> u64 {
        self.rejected_work.load(Ordering::Acquire)
    }
}

/// Panic-safe RAII permit tracking raw inbound request bytes reserved against a
/// [`ListenerByteBudget`]. Every reserved byte is released automatically on [`Drop`].
#[derive(Debug)]
pub(crate) struct BytePermit {
    budget: Arc<ListenerByteBudget>,
    reserved: usize,
}

impl BytePermit {
    /// Atomically reserve `delta` additional bytes BEFORE allocating/buffering them.
    /// Updates `peak_bytes` on success; increments `rejected_bytes` and returns `Err(())`
    /// without mutating `self.reserved` if the listener cap would be exceeded or overflowed.
    pub(crate) fn try_grow(&mut self, delta: usize) -> Result<(), ()> {
        if delta == 0 {
            return Ok(());
        }
        let mut cur = self.budget.in_flight_bytes.load(Ordering::Acquire);
        loop {
            let Some(next) = cur.checked_add(delta) else {
                self.budget.rejected_bytes.fetch_add(1, Ordering::AcqRel);
                return Err(());
            };
            if next > self.budget.max_bytes {
                self.budget.rejected_bytes.fetch_add(1, Ordering::AcqRel);
                return Err(());
            }
            match self.budget.in_flight_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.reserved = self.reserved.saturating_add(delta);
                    self.budget.peak_bytes.fetch_max(next, Ordering::AcqRel);
                    return Ok(());
                }
                Err(observed) => cur = observed,
            }
        }
    }

    /// Atomically release all bytes currently held by this permit back to the listener budget.
    pub(crate) fn release_all(&mut self) {
        let bytes = std::mem::replace(&mut self.reserved, 0);
        if bytes != 0 {
            self.budget
                .in_flight_bytes
                .fetch_sub(bytes, Ordering::AcqRel);
        }
    }
}

impl Drop for BytePermit {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// Panic-safe RAII permit holding one concurrent in-flight execution slot in a
/// [`ListenerByteBudget`].
#[derive(Debug)]
pub(crate) struct WorkPermit {
    budget: Arc<ListenerByteBudget>,
}

impl Drop for WorkPermit {
    fn drop(&mut self) {
        self.budget.in_flight_work.fetch_sub(1, Ordering::AcqRel);
    }
}
