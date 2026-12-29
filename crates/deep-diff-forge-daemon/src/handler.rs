// DDF review route: DDF-R26, DDF-R27, DDF-R29. Status and remaining work are recorded in the linked ledger; this comment does not claim delivery.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#remaining-module-routes
// Module index: docs/RECOMMENDATION_INTEGRATION.md#remaining-module-routes
use crate::admission::{Admission, Answering};
use crate::metrics::Metrics;
use crate::protocol::{
    INPUT_CONTRACT_REFUSED, PATCH_PARSE_FAILED, PROTOCOL_UNSUPPORTED, PROTOCOL_VERSION,
    RESOURCE_EXHAUSTED, Request, RpcError, SESSION_NOT_FOUND,
};
use crate::retained::estimated_session_bytes;
use deep_diff_forge_core::ReviewFile;
use deep_diff_forge_graph::{RankedFile, rank};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// Maximum number of concurrent review sessions retained in memory.
///
/// When a `session.open` request would push the count past this limit, the
/// least-recently-used session is evicted first. This provides a hard bound on
/// daemon memory growth regardless of how many sessions a client opens without
/// closing them (denial-of-service hardening).
///
/// 64 concurrent review sessions is generous for interactive use (a typical
/// editor opens one or two) while keeping the worst-case memory footprint
/// bounded to `O(MAX_SESSIONS × patch_size)`.
pub(crate) const MAX_SESSIONS: usize = 64;

/// Maximum tracked heap payload retained across all sessions.
///
/// A session-count limit alone permits `MAX_SESSIONS` near-64 MiB patches to
/// retain several GiB. The byte budget makes retention independent of request
/// count; LRU sessions are evicted until both limits are satisfied.
const MAX_RETAINED_SESSION_BYTES: usize = 128 * 1024 * 1024;

/// Per-session state stored inside the engine.
struct SessionEntry {
    /// Shared, so a snapshot ranks it after the session lock is released.
    files: Arc<Vec<ReviewFile>>,
    /// The heap bytes `files` holds, every field counted ([`estimated_session_bytes`]).
    retained_bytes: usize,
    /// Monotonically increasing access tick; updated on open and on snapshot.
    /// The session with the smallest tick is the least-recently-used candidate
    /// for eviction when the cap is reached.
    last_tick: u64,
}

/// A parsed patch ready to be retained as a session, with its retained size already estimated.
/// The estimate walks the whole model, so it is made here, before the session lock is taken.
struct SessionPayload {
    files: Arc<Vec<ReviewFile>>,
    retained_bytes: usize,
}

impl SessionPayload {
    fn new(files: Vec<ReviewFile>) -> Self {
        let retained_bytes = estimated_session_bytes(&files);
        Self {
            files: Arc::new(files),
            retained_bytes,
        }
    }
}

/// The session table: the daemon's only mutable review state. One lock in [`Engine`] owns it,
/// and every method here is bookkeeping, so the lock is never held while a patch is parsed or
/// ranked or Git runs.
///
/// Session retention is bounded at `MAX_SESSIONS`. When capacity is reached,
/// opening a new session evicts the least-recently-used (LRU) entry — the one
/// with the smallest `last_tick` value — before inserting the new one.
struct Sessions {
    entries: HashMap<String, SessionEntry>,
    next_session: u64,
    /// Monotonically increasing counter incremented on every session open or
    /// snapshot access; used for LRU ordering.
    tick: u64,
    retained_bytes: usize,
    max_retained_bytes: usize,
}

impl Sessions {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            next_session: 1,
            tick: 0,
            retained_bytes: 0,
            max_retained_bytes: MAX_RETAINED_SESSION_BYTES,
        }
    }

    /// Drop every session after a panic while the table was held (anchor A-03): the table and its
    /// byte accounting may be inconsistent, so they start again empty. The session-id counter is
    /// kept, so no old id is reused.
    fn reset(&mut self) {
        self.entries.clear();
        self.retained_bytes = 0;
        self.tick = 0;
    }

    /// Advance the global tick and return the new value.
    fn next_tick(&mut self) -> u64 {
        if self.tick == u64::MAX {
            // Rebase the at-most-64 entries while preserving their order, so a
            // multi-decade daemon cannot panic or invert LRU ordering.
            let mut ordered: Vec<(String, u64)> = self
                .entries
                .iter()
                .map(|(id, entry)| (id.clone(), entry.last_tick))
                .collect();
            ordered.sort_by_key(|(_, tick)| *tick);
            for (index, (id, _)) in ordered.into_iter().enumerate() {
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.last_tick = index as u64 + 1;
                }
            }
            self.tick = self.entries.len() as u64;
        }
        self.tick += 1;
        self.tick
    }

    /// Evict the least-recently-used session, returning whether one existed.
    fn evict_lru(&mut self) -> bool {
        // Find the key with the smallest last_tick (LRU).
        let lru_key = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_tick)
            .map(|(key, _)| key.clone());
        if let Some(key) = lru_key
            && let Some(removed) = self.entries.remove(&key)
        {
            self.retained_bytes = self.retained_bytes.saturating_sub(removed.retained_bytes);
            return true;
        }
        false
    }

    fn open_session(&mut self, payload: SessionPayload) -> Result<String, RpcError> {
        let SessionPayload {
            files,
            retained_bytes,
        } = payload;
        if retained_bytes > self.max_retained_bytes {
            return Err(RpcError::new(
                RESOURCE_EXHAUSTED,
                "session exceeds the retained-memory budget",
            ));
        }
        // At most one eviction per session held, so the loop ends even if eviction stops working.
        for _ in 0..=self.entries.len() {
            let over = self.entries.len() >= MAX_SESSIONS
                || self.retained_bytes.saturating_add(retained_bytes) > self.max_retained_bytes;
            if !over || !self.evict_lru() {
                break;
            }
        }

        // Wrap safely and skip any still-live id after the theoretical wrap. At most
        // `MAX_SESSIONS` ids are live, so one of the next `MAX_SESSIONS + 1` candidates is free.
        let id = (0..=MAX_SESSIONS)
            .map(|_| {
                let candidate = format!("s{}", self.next_session);
                self.next_session = self.next_session.checked_add(1).unwrap_or(1);
                candidate
            })
            .find(|candidate| !self.entries.contains_key(candidate))
            .ok_or_else(|| RpcError::new(RESOURCE_EXHAUSTED, "no free session id"))?;
        let tick = self.next_tick();
        self.retained_bytes = self.retained_bytes.saturating_add(retained_bytes);
        self.entries.insert(
            id.clone(),
            SessionEntry {
                files,
                retained_bytes,
                last_tick: tick,
            },
        );
        Ok(id)
    }

    /// A session's parsed patch, refreshing its LRU tick. The patch is shared, not cloned; the
    /// caller ranks it after the lock is released.
    fn snapshot_files(&mut self, id: &str) -> Option<Arc<Vec<ReviewFile>>> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(id)?;
        entry.last_tick = tick;
        Some(Arc::clone(&entry.files))
    }

    fn close_session(&mut self, id: &str) -> bool {
        if let Some(removed) = self.entries.remove(id) {
            self.retained_bytes = self.retained_bytes.saturating_sub(removed.retained_bytes);
            true
        } else {
            false
        }
    }
}

/// Daemon engine: the session table, lifecycle state and the request admission gate.
///
/// One engine serves every connection thread at once (`&Engine` is all a request needs). Only
/// the session table is mutable, and its lock is held for bookkeeping alone; parsing, ranking,
/// rendering and Git run outside it, so requests run in parallel. The work running at once is
/// bounded by [`Admission`] (the summed request bytes) and by the server's connection limit.
pub struct Engine {
    sessions: Mutex<Sessions>,
    running: AtomicBool,
    pid: u32,
    started: Instant,
    /// Repository roots `review.change` may read, each held as the directory it named when it
    /// was allowed (KI-027). Empty: it reads none.
    allowed_repos: crate::roots::AllowedRoots,
    admission: Admission,
    read_budget: crate::admission::ReadBudget,
    answering: Answering,
    metrics: Metrics,
    log_format: crate::log::LogFormat,
    /// How long a client has to read one response ([`crate::serve::RESPONSE_WRITE_LIMIT`]).
    write_limit: std::time::Duration,
    /// How a parse failure is worded in the protocol-2 methods' errors.
    wording: Wording,
    /// The smallest `max_bytes` a view accepts ([`crate::views::Bounds::least`]).
    view_least: usize,
}

/// How an error worded from a [`deep_diff_forge_patch::PatchParseError`] reads: as released (the
/// failing line quoted), or without any text of the input
/// ([`deep_diff_forge_patch::PatchParseError::without_input`]): `diff.diagnostics` always, and
/// every method of an engine built [`Engine::without_input_in_errors`] (MCP's).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wording {
    Released,
    WithoutInput,
}

impl Wording {
    fn parse(self, error: &deep_diff_forge_patch::PatchParseError) -> String {
        match self {
            Self::Released => error.to_string(),
            Self::WithoutInput => error.without_input().to_string(),
        }
    }
}

// Every connection thread shares one engine, so a field that is not thread-safe fails the build
// here rather than at the server's `Arc`.
const _: () = {
    const fn shared_across_threads<T: Send + Sync>() {}
    shared_across_threads::<Engine>();
};

/// The Git time limit for one `review.change`: a stalled Git cannot hold its connection longer.
pub const REVIEW_CHANGE_GIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    /// Create a fresh engine bound to the current process.
    #[must_use]
    #[expect(
        clippy::disallowed_methods,
        reason = "the daemon uptime clock, read once when the engine starts"
    )]
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(Sessions::new()),
            running: AtomicBool::new(true),
            pid: std::process::id(),
            started: Instant::now(),
            allowed_repos: crate::roots::AllowedRoots::default(),
            admission: Admission::default(),
            read_budget: crate::admission::ReadBudget::default(),
            answering: Answering::default(),
            metrics: Metrics::new(),
            log_format: crate::log::LogFormat::Text,
            write_limit: crate::serve::RESPONSE_WRITE_LIMIT,
            wording: Wording::Released,
            view_least: crate::views::MIN_MAX_BYTES,
        }
    }

    /// How `method` words a parse failure: protocol 3's `diff.diagnostics` names no text of the
    /// patch on any engine; the protocol-2 methods keep their released message unless the engine
    /// was built [`Self::without_input_in_errors`].
    fn wording_of(&self, method: &str) -> Wording {
        if method == "diff.diagnostics" {
            Wording::WithoutInput
        } else {
            self.wording
        }
    }

    /// Word every parse failure without the input's text, as `diff.diagnostics` does, in every
    /// method this engine answers (an in-process server whose answers a model reads: MCP). The
    /// socket daemon keeps the protocol-2 methods' released messages, which quote the line.
    #[must_use]
    pub const fn without_input_in_errors(mut self) -> Self {
        self.wording = Wording::WithoutInput;
        self
    }

    /// Let a view page at any `max_bytes` from [`crate::views::STEP_FLOOR`] (a page at it holds
    /// its first step alone), for an in-process caller that fits a page by whole steps (MCP's,
    /// whose answer carries the page twice). A socket or `rpc` engine keeps the documented
    /// range from [`crate::views::MIN_MAX_BYTES`].
    #[must_use]
    pub const fn paging_by_steps(mut self) -> Self {
        self.view_least = crate::views::STEP_FLOOR;
        self
    }

    /// Let `review.change` read repositories at or under these roots, which the operator names
    /// (`--allow-repo`). Each root is resolved to its canonical path now and held as the
    /// directory that path names now ([`crate::AllowedRoots`]); one that does not exist is an
    /// error, so a typo cannot silently allow nothing or something else. A root
    /// removed, renamed or replaced after this is refused (KI-027): restart the server.
    ///
    /// # Errors
    /// The root and the I/O error when a root cannot be resolved.
    pub fn allowing_repos(
        mut self,
        roots: &[std::path::PathBuf],
    ) -> Result<Self, (std::path::PathBuf, std::io::Error)> {
        self.allowed_repos.extend(roots)?;
        Ok(self)
    }

    /// Let `review.change` read repositories under `roots`, already held (MCP holds its roots
    /// once, when it starts, and builds an engine per call: before 0.11.2 each call resolved the
    /// roots again, so a root replaced by a link read the directory the link names).
    #[must_use]
    pub fn allowing_held(mut self, roots: &crate::roots::AllowedRoots) -> Self {
        self.allowed_repos = roots.clone();
        self
    }

    /// The session table, for bookkeeping only: never hold it across parsing, ranking or Git.
    /// A panic while it was held may have left it half-updated, so a poisoned table is emptied
    /// (anchor A-03) and served again; the pid, start time, `running` and the session-id counter
    /// are kept, so no old id is reused. A panic outside the table leaves every session intact.
    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(|poisoned| {
            let mut table = poisoned.into_inner();
            table.reset();
            self.sessions.clear_poison();
            self.metrics.session_reset();
            table
        })
    }

    /// Write the daemon's log lines in `format` (`daemon start --log-format`).
    #[must_use]
    pub fn with_log_format(mut self, format: crate::log::LogFormat) -> Self {
        self.log_format = format;
        self
    }

    /// How the daemon writes its log lines.
    #[must_use]
    pub const fn log_format(&self) -> crate::log::LogFormat {
        self.log_format
    }

    /// Write one log line for `event`.
    pub fn log(&self, event: &str, message: &str) {
        crate::log::write(self.log_format, event, message);
    }

    /// The counters `daemon.metrics` reports.
    #[must_use]
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    /// The gate on the request bytes in flight, for a server that runs requests in parallel.
    #[must_use]
    pub fn admission(&self) -> &Admission {
        &self.admission
    }

    /// The cap on request-line bytes held across connections while they are read and answered
    /// ([`crate::admission::MAX_READ_BYTES`]).
    #[must_use]
    pub fn read_budget(&self) -> &crate::admission::ReadBudget {
        &self.read_budget
    }

    /// The engine with a read budget of `limit` bytes, for tests that fill it.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_read_budget(mut self, limit: usize) -> Self {
        self.read_budget = crate::admission::ReadBudget::new(limit);
        self
    }

    /// The engine with an in-flight budget of `budget` bytes, for tests that fill it.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_admission_budget(mut self, budget: usize) -> Self {
        self.admission = Admission::new(budget);
        self
    }

    /// How long a client has to read one whole response before its connection is closed.
    #[must_use]
    pub fn write_limit(&self) -> std::time::Duration {
        self.write_limit
    }

    /// The engine with a response write limit of `limit`, for tests with a client that stops
    /// reading.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_write_limit(mut self, limit: std::time::Duration) -> Self {
        self.write_limit = limit;
        self
    }

    /// The requests read and not yet answered, which a stop waits for.
    #[must_use]
    pub fn answering(&self) -> &Answering {
        &self.answering
    }

    /// Stop serving, as `daemon.shutdown` does: the accept loop ends at its next connection and
    /// the answers in progress drain. The daemon calls it on SIGTERM and SIGINT.
    pub fn stop(&self) {
        self.running.store(false, Ordering::Release);
    }

    /// Whether the engine is still serving (cleared by `daemon.shutdown`).
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Number of open sessions (always `<= MAX_SESSIONS`).
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.sessions().entries.len()
    }

    /// Test-only: panic while the session table is held, to exercise its recovery.
    #[cfg(test)]
    pub(crate) fn panic_holding_sessions(&self) {
        let _table = self.sessions();
        panic!("test-only panic while holding the session table");
    }
}

/// One method the daemon implements, as `engine.methods` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodSpec {
    pub name: &'static str,
    /// The `params` object, as `name: type` pairs (`?` marks an optional one).
    pub params: &'static str,
    /// The shape of `result`.
    pub result: &'static str,
    /// The protocol version that introduced it.
    pub since: u32,
    /// How much of the in-flight budget a request of this method holds while it runs.
    pub work: Work,
}

/// What bounds a method's working memory, so admission can weigh a request before it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// Bounded by its request line: the patch it carries, parsed and rendered.
    Request,
    /// Acquires a change from Git, up to the patch byte budget, whatever the line's length.
    GitAcquisition,
}

impl Work {
    /// The bytes of the in-flight budget a request of `line_bytes` holds.
    #[must_use]
    pub fn weight(self, line_bytes: usize) -> usize {
        match self {
            Self::Request => line_bytes,
            Self::GitAcquisition => line_bytes.max(deep_diff_forge_patch::DEFAULT_BYTE_BUDGET),
        }
    }
}

/// The admission weight of a request line: its method's [`Work`], or the line's own length for
/// a method the daemon does not have (refused at once).
#[must_use]
pub fn request_weight(request: &Request, line_bytes: usize) -> usize {
    METHODS
        .iter()
        .find(|m| m.name == request.method)
        .map_or(line_bytes, |m| m.work.weight(line_bytes))
}

impl MethodSpec {
    /// The names in [`MethodSpec::params`] (`name: type` or `name?: type`, comma-separated).
    pub fn param_names(&self) -> impl Iterator<Item = &'static str> {
        self.params
            .split(", ")
            .filter_map(|param| param.split(':').next())
            .map(|name| name.trim().trim_end_matches('?'))
            .filter(|name| !name.is_empty())
    }
}

const fn method(
    name: &'static str,
    params: &'static str,
    result: &'static str,
    since: u32,
    work: Work,
) -> MethodSpec {
    MethodSpec {
        name,
        params,
        result,
        since,
        work,
    }
}

/// Every method [`dispatch`] answers; a test keeps this list and the dispatcher in step.
pub const METHODS: &[MethodSpec] = &[
    method(
        "engine.initialize",
        "protocol?: integer",
        "{server, version, protocol, methods}",
        0,
        Work::Request,
    ),
    method(
        "engine.methods",
        "",
        "{protocol, methods: [{name, params, result, since}]}",
        1,
        Work::Request,
    ),
    method(
        "daemon.health",
        "",
        "{status, version, pid, sessions, retained_bytes, cache_entries, protocol}",
        0,
        Work::Request,
    ),
    method(
        "daemon.status",
        "",
        "{running, uptime_secs, sessions, version, protocol}",
        0,
        Work::Request,
    ),
    method("daemon.shutdown", "", "{stopping}", 0, Work::Request),
    method(
        "diff.plan",
        "patch: string",
        "[ranked file]",
        0,
        Work::Request,
    ),
    method(
        "diff.compute",
        "patch: string, require_files?: boolean, require_hunks?: boolean",
        "the deep-diff-forge.review.v0 document `deep-diff-forge --stdin-patch --json` prints for the same patch; hunk line ranges are the patch's own claim; Git places a hunk at old line 0 or 1 at the start of the file, and one whose last line is not context at the end of the file",
        1,
        Work::Request,
    ),
    method(
        "diff.rank",
        "patch: string, require_files?: boolean, require_hunks?: boolean",
        "the deep-diff-forge.rank.v0 document `deep-diff-forge --stdin-patch --rank --json` prints for the same patch, with canonical_json: its exact bytes",
        1,
        Work::Request,
    ),
    method(
        "review.outline",
        "patch: string, require_files?: boolean, require_hunks?: boolean, max_bytes?: integer, cursor?: string",
        "deep-diff-forge.review-outline.v0: files in review-risk order with their hunks' addresses, ranges, headings and counts, no line text; next_cursor continues; hunk line ranges are the patch's own claim; Git places a hunk at old line 0 or 1 at the start of the file, and one whose last line is not context at the end of the file",
        1,
        Work::Request,
    ),
    method(
        "review.hunks",
        "patch: string, require_files?: boolean, require_hunks?: boolean, addresses?: [string], paths?: [string], max_bytes?: integer, cursor?: string",
        "deep-diff-forge.review-hunks.v0: the chosen hunks verbatim (all, by address or by path), within max_bytes; a hunk split across pages carries complete: false until its last page; next_cursor continues; hunk line ranges are the patch's own claim; Git places a hunk at old line 0 or 1 at the start of the file, and one whose last line is not context at the end of the file",
        1,
        Work::Request,
    ),
    method(
        "review.change",
        "repo: string, selection: \"staged\"|\"working_tree\"|\"range\", range?: \"A..B\", include_untracked?: boolean, view?: \"outline\"|\"hunks\"|\"review\"|\"rank\", require_files?: boolean, require_hunks?: boolean, addresses?: [string], paths?: [string], max_bytes?: integer, cursor?: string",
        "the chosen view of the change Git returns for the selection, sealed over Git's exact bytes, with an acquisition member; only for a repository at or under a root the operator allowed (--allow-repo), and Git is stopped after 30 s; hunk line ranges are the patch's own claim; Git places a hunk at old line 0 or 1 at the start of the file, and one whose last line is not context at the end of the file",
        1,
        Work::GitAcquisition,
    ),
    method(
        "session.open",
        "patch: string",
        "{session, files}",
        0,
        Work::Request,
    ),
    method(
        "session.snapshot",
        "session: string",
        "[ranked file]",
        0,
        Work::Request,
    ),
    method(
        "session.close",
        "session: string",
        "{closed}",
        0,
        Work::Request,
    ),
    method(
        "daemon.metrics",
        "",
        "deep-diff-forge.daemon-metrics.v0: requests, errors and latency per method; admission, connection and engine counters since the daemon started",
        2,
        Work::Request,
    ),
    method(
        "findings.verify",
        "patch: string, findings: [object], require_files?: boolean, require_hunks?: boolean",
        "deep-diff-forge.findings.v0: each finding accepted (anchor, address and line checked against the sealed review, body sanitised) or refused with a reason; claim_verified is always false",
        2,
        Work::Request,
    ),
    method(
        "diff.diagnostics",
        "patch: string, require_files?: boolean, require_hunks?: boolean, max_bytes?: integer, cursor?: string",
        "one page of the deep-diff-forge.diagnostics.v0 document `deep-diff-forge --stdin-patch --diagnostics --json` prints for the same patch: whole diagnostics within max_bytes (4096 to 16777216, the page as emitted), each file's cut entry with its first diagnostic, the texts they name, and page {first, count, total, next_cursor, document_sha256}, the SHA-256 of the document's bytes",
        3,
        Work::Request,
    ),
];

/// Dispatch a parsed request against the engine, returning the result value or
/// a typed [`RpcError`].
///
/// # Errors
///
/// Returns [`RpcError`] for unknown methods, missing/invalid params, patch
/// parse failures, or unknown sessions.
pub fn dispatch(request: &Request, engine: &Engine) -> Result<Value, RpcError> {
    let version = env!("CARGO_PKG_VERSION");
    // `METHODS` is the authority: a request is dispatched on its `METHODS` entry, so a name it does
    // not list is never dispatched and an arm added below without an entry is unreachable rather
    // than undiscoverable (council sb1).
    let Some(spec) = METHODS.iter().find(|m| m.name == request.method) else {
        return Err(RpcError::method_not_found(&request.method));
    };
    refuse_unknown_params(spec, &request.params)?;
    // Each request asks `git version` again before its first Git command (lane CFGHOOK of
    // 0.11.2, Vesper's answer 1: admission per request at a long-running server).
    deep_diff_forge_core::git_admission::begin_request();
    // A request that waited out its client's deadline for admission is not started (C9).
    crate::deadline::check()?;
    let wording = engine.wording_of(spec.name);
    match spec.name {
        "engine.initialize" => {
            // Versions are additive, so any version up to ours is served, and the answer lists the
            // methods that version has. A newer one, or a non-integer, is refused rather than
            // silently answered in another dialect.
            // `null` names no protocol: refused as before, never read as "the newest" (the one
            // optional param whose `null` is not its absence).
            let speaks = match request.params.get("protocol") {
                None => PROTOCOL_VERSION,
                Some(value)
                    if whole_number(value)
                        .is_some_and(|n| n.is_ok_and(|n| n <= u64::from(PROTOCOL_VERSION))) =>
                {
                    whole_number(value)
                        .and_then(Result::ok)
                        .and_then(|n| u32::try_from(n).ok())
                        .unwrap_or(PROTOCOL_VERSION)
                }
                Some(other) => {
                    return Err(RpcError::new(
                        PROTOCOL_UNSUPPORTED,
                        format!(
                            "protocol {other} is not supported; this daemon speaks 0 to {PROTOCOL_VERSION}"
                        ),
                    ));
                }
            };
            Ok(json!({
                "server": "deep-diff-forge",
                "version": version,
                "protocol": speaks,
                "methods": METHODS.iter().filter(|m| m.since <= speaks).map(|m| m.name).collect::<Vec<_>>(),
            }))
        }
        "engine.methods" => Ok(json!({
            "protocol": PROTOCOL_VERSION,
            "methods": METHODS
                .iter()
                .map(|m| json!({"name": m.name, "params": m.params, "result": m.result, "since": m.since}))
                .collect::<Vec<_>>(),
        })),
        "daemon.health" => Ok(health(engine, version)),
        "daemon.status" => Ok(json!({
            "running": engine.is_running(),
            "uptime_secs": engine.started.elapsed().as_secs(),
            "sessions": engine.session_count(),
            "version": version,
            "protocol": PROTOCOL_VERSION,
        })),
        "daemon.shutdown" => {
            engine.stop();
            Ok(json!({"stopping": true}))
        }
        "diff.plan" => {
            let files = parse_patch_param(request, wording)?;
            Ok(ranked_json(&rank(&files)))
        }
        "diff.compute" => review_document(&sealed(request, wording)?),
        "diff.rank" => Ok(rank_document(&sealed(request, wording)?)),
        "diff.diagnostics" => {
            let page = page_param(&request.params, crate::pages::MIN_PAGE_BYTES)?;
            crate::pages::page(&sealed(request, wording)?, &page)
                .map_err(|e| RpcError::invalid_params(e.to_string()))
        }
        "review.change" => change_request(&request.params, engine, wording),
        "review.outline" => review_outline(request, wording, engine.view_least),
        "review.hunks" => review_hunks(request, wording, engine.view_least),
        "session.open" => session_open(request, engine),
        "session.snapshot" => {
            let id = str_param(&request.params, "session")?;
            // The table is released at the end of this statement; ranking runs outside it.
            let files = engine.sessions().snapshot_files(&id);
            crate::deadline::check()?;
            match files {
                Some(files) => Ok(ranked_json(&rank(&files))),
                None => Err(RpcError::new(
                    SESSION_NOT_FOUND,
                    format!(
                        "no such session: {}",
                        deep_diff_forge_core::display_safe_bounded(&id, 256)
                    ),
                )),
            }
        }
        "session.close" => {
            let id = str_param(&request.params, "session")?;
            let closed = engine.sessions().close_session(&id);
            if closed {
                engine.metrics.session_closed();
            }
            Ok(json!({"closed": closed}))
        }
        "findings.verify" => findings_verify(request, wording),
        "daemon.metrics" => Ok(engine.metrics.document(engine.started.elapsed(), version)),
        other => Err(RpcError::method_not_found(other)),
    }
}

/// `session.open`: parse the patch outside the session lock, then retain it, counting the
/// sessions it evicted to make room.
fn session_open(request: &Request, engine: &Engine) -> Result<Value, RpcError> {
    let files = parse_patch_param(request, engine.wording)?;
    let count = files.len();
    let payload = SessionPayload::new(files);
    let (id, evicted, retained) = {
        let mut table = engine.sessions();
        let before = table.entries.len();
        let id = table.open_session(payload)?;
        (id, before + 1 - table.entries.len(), table.retained_bytes)
    };
    engine.metrics.session_opened(retained);
    engine.metrics.sessions_evicted(evicted);
    Ok(json!({"session": id, "files": count}))
}

/// `daemon.health`: one read of the session table, so the count and the bytes describe the same
/// moment.
fn health(engine: &Engine, version: &str) -> Value {
    let (sessions, retained_bytes) = {
        let table = engine.sessions();
        (table.entries.len(), table.retained_bytes)
    };
    json!({
        "status": "ok",
        "version": version,
        "pid": engine.pid,
        "sessions": sessions,
        "retained_bytes": retained_bytes,
        // Reserved: there is no response cache, so the count is truly 0 (decision D-03).
        "cache_entries": 0,
        "protocol": PROTOCOL_VERSION,
    })
}

/// The patch param sealed under the request's input contracts (`InputGuards`): the one parse →
/// guard → seal path (anchor C-05) the CLI's `--stdin-patch` uses, so `diff.compute` and
/// `diff.rank` answer for exactly the bytes they were sent.
fn sealed(
    request: &Request,
    wording: Wording,
) -> Result<deep_diff_forge_patch::SealedReview, RpcError> {
    let patch = str_param(&request.params, "patch")?;
    let guards = deep_diff_forge_patch::InputGuards {
        files: bool_param(&request.params, "require_files")?,
        hunks: bool_param(&request.params, "require_hunks")?,
    };
    let review = deep_diff_forge_patch::SealedReview::new(
        patch.as_bytes(),
        guards,
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|error| match error {
        // The domain code is the CLI's exit code for the same refusal: 4 (PATCH_PARSE_FAILED),
        // or 3 for a header that is not UTF-8 (`PatchParseError::exit_code`).
        deep_diff_forge_patch::ReviewError::Parse(e) => {
            RpcError::new(i64::from(e.exit_code()), wording.parse(&e))
        }
        refused @ deep_diff_forge_patch::ReviewError::Refused(_) => {
            RpcError::new(INPUT_CONTRACT_REFUSED, refused.to_string())
        }
    })?;
    // The parse is the heaviest stage; past the deadline, the rest is not done (C9).
    crate::deadline::check()?;
    Ok(review)
}

/// `review.change` on `engine`: its allowed roots and the smallest `max_bytes` its views take.
fn change_request(params: &Value, engine: &Engine, wording: Wording) -> Result<Value, RpcError> {
    review_change_within(params, &engine.allowed_repos, wording, engine.view_least)
}

/// `review.outline`: the outline of the sealed patch, one page.
fn review_outline(request: &Request, wording: Wording, least: usize) -> Result<Value, RpcError> {
    let page = page_param(&request.params, least)?;
    let bounds = crate::views::Bounds { least, reserve: 0 };
    crate::views::outline_within(&sealed(request, wording)?, &page, bounds)
        .map_err(|e| view_error(&e))
}

/// `review.hunks`: the chosen hunks of the sealed patch, one page.
fn review_hunks(request: &Request, wording: Wording, least: usize) -> Result<Value, RpcError> {
    let selection = selection_param(&request.params)?;
    let page = page_param(&request.params, least)?;
    let bounds = crate::views::Bounds { least, reserve: 0 };
    crate::views::hunks_within(&sealed(request, wording)?, &selection, &page, bounds)
        .map_err(|e| view_error(&e))
}

/// `diff.compute`: the review document the CLI's `--stdin-patch --json` prints for the same patch.
fn review_document(review: &deep_diff_forge_patch::SealedReview) -> Result<Value, RpcError> {
    serde_json::from_str(&review.to_json()).map_err(|e| {
        RpcError::new(
            crate::protocol::INTERNAL_ERROR,
            format!("review document is not JSON: {e}"),
        )
    })
}

/// An optional boolean param: absent is `false`; any other type is invalid.
/// `findings.verify`: check agent findings (`findings`, one object per finding) against the
/// sealed patch. The findings are hashed as the JSONL they make: one compact object per line,
/// keys sorted, UTF-8 unescaped, each line ending in a newline. The CLI hashes a file's exact
/// bytes, so a file in that form gives the same `findings_sha256`.
fn findings_verify(request: &Request, wording: Wording) -> Result<Value, RpcError> {
    use deep_diff_forge_agent::findings::{MAX_FINDINGS_BYTES, document, verify};
    let review = sealed(request, wording)?;
    let Some(Value::Array(items)) = request.params.get("findings") else {
        return Err(RpcError::invalid_params(
            "findings must be an array of finding objects",
        ));
    };
    let lines: Vec<String> = items.iter().map(Value::to_string).collect();
    let bytes = lines.iter().map(|l| l.len() + 1).sum::<usize>();
    if bytes > MAX_FINDINGS_BYTES {
        return Err(RpcError::new(
            RESOURCE_EXHAUSTED,
            format!(
                "findings are {bytes} bytes as JSONL, over the {MAX_FINDINGS_BYTES}-byte limit"
            ),
        ));
    }
    let mut jsonl = String::with_capacity(bytes);
    for line in &lines {
        jsonl.push_str(line);
        jsonl.push('\n');
    }
    let seal = review.seal();
    let verdict = verify(
        review.files(),
        &seal.input_sha256,
        lines.iter().map(String::as_str),
    );
    Ok(document(
        &verdict,
        &seal.input_sha256,
        &deep_diff_forge_core::sha256_hex(jsonl.as_bytes()),
        &seal.tool_version,
    ))
}

fn bool_param(params: &Value, key: &str) -> Result<bool, RpcError> {
    match optional_param(params, key) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(RpcError::invalid_params(format!(
            "param '{key}' must be a boolean"
        ))),
    }
}

fn parse_patch_param(request: &Request, wording: Wording) -> Result<Vec<ReviewFile>, RpcError> {
    let patch = str_param(&request.params, "patch")?;
    let files = deep_diff_forge_patch::parse(&patch)
        .map_err(|e| RpcError::new(PATCH_PARSE_FAILED, wording.parse(&e)))?;
    crate::deadline::check()?;
    Ok(files)
}

/// The most rendered bytes of a request-named path or value that a `review.change` error repeats.
/// Bug hunt 2026-11-01: before, the whole text was repeated, three times its size for bidi
/// characters, and the MCP server, which does not go through `error_response`, sent it whole.
const ECHO_BYTES: usize = 1024;

/// A `review.change` acquisition error as the daemon answers it.
fn acquire_error(e: deep_diff_forge_patch::GitAcquireError, wording: Wording) -> RpcError {
    // One of the four fixed descriptor refusals (lane PDOOR; Vesper's answer 12, section 4).
    if let Some(fixed) = e.descriptor_refusal() {
        return RpcError::new(crate::protocol::GIT_FAILED, fixed);
    }
    match e {
        // The configuration defines a hook, or its listing cannot be read for one, or did not
        // complete after a command that can run one (lane CFGHOOK of 0.11.2): a refusal of the repository as it stands, as the look inside it is; the
        // words are fixed and repeat nothing of the configuration.
        deep_diff_forge_patch::GitAcquireError::InvalidSelection { .. }
        | deep_diff_forge_patch::GitAcquireError::ConfigurationHook { .. }
        | deep_diff_forge_patch::GitAcquireError::ConfigurationUnreadable
        | deep_diff_forge_patch::GitAcquireError::ConfigurationUnchecked => {
            RpcError::invalid_params(e.to_string())
        }
        // A header Git wrote that is not UTF-8 (a file name) is the change's own: the command
        // line's exit 4 (`change_input`), not 3 (`io`, retry) (S3.27.f).
        deep_diff_forge_patch::GitAcquireError::Parse(
            deep_diff_forge_patch::PatchParseError::LossyHeader { .. },
        ) => RpcError::new(
            PATCH_PARSE_FAILED,
            format!("refused (a file name that is not UTF-8): {e}"),
        ),
        deep_diff_forge_patch::GitAcquireError::Parse(ref parse) => {
            let message = match wording {
                Wording::Released => e.to_string(),
                // `GitAcquireError`'s own words around the parse failure, which it quotes.
                Wording::WithoutInput => format!(
                    "authoritative patch failed to parse: {}",
                    parse.without_input()
                ),
            };
            RpcError::new(i64::from(parse.exit_code()), message)
        }
        // Git's own words are not repeated to a client: they quoted what Git read, a value of a
        // file the repository's configuration includes from outside the roots among it (review
        // of C1, Vesper M3). The command line's Git inputs print them to the user's terminal.
        deep_diff_forge_patch::GitAcquireError::CommandFailed { command, code, .. } => {
            let ended = code.map_or_else(
                || "was stopped by a signal".to_owned(),
                |code| format!("exited with status {code}"),
            );
            RpcError::new(
                crate::protocol::GIT_FAILED,
                format!("`{command}` {ended}; {NOT_REPEATED}"),
            )
        }
        deep_diff_forge_patch::GitAcquireError::Spawn { command, .. } => RpcError::new(
            crate::protocol::GIT_FAILED,
            format!("could not run `{command}` (the system's words are not repeated to a client)"),
        ),
        // A reading that ended with no answer (package NOANS of 0.11.2): the command, not the rest.
        deep_diff_forge_patch::GitAcquireError::NoAnswer { command, .. }
        | deep_diff_forge_patch::GitAcquireError::ResponseTooLarge {
            reading: command, ..
        } => RpcError::new(
            crate::protocol::GIT_FAILED,
            format!("`{command}` gave no answer DDF can use"),
        ),
        other => RpcError::new(crate::protocol::GIT_FAILED, other.to_string()),
    }
}

/// What a `review.change` answer says in place of Git's own words (review of C1, Vesper M3).
const NOT_REPEATED: &str =
    "Git's own words are not repeated to a client: run the command in the repository to see them";

/// `review.change`: acquire a change from Git in an allowed repository, seal it, and answer with
/// the chosen view. Git runs with the acquisition crate's fixed argv and a 30 s limit; nothing
/// is written by DDF (Git, for a working-tree selection, can refresh the timestamp cache of the
/// repository's index, as a plain `git diff` does). A repository outside every allowed root is
/// refused before Git reads content; Git finds it once, no higher than its root.
#[cfg(test)]
fn review_change(
    params: &Value,
    allowed: &[std::path::PathBuf],
    wording: Wording,
) -> Result<Value, RpcError> {
    let held = crate::roots::AllowedRoots::hold(allowed)
        .map_err(|(root, e)| RpcError::invalid_params(format!("{}: {e}", root.display())))?;
    review_change_within(params, &held, wording, crate::views::MIN_MAX_BYTES)
}

/// [`review_change`] on an engine whose views accept `max_bytes` from `least`. A view's page
/// keeps room for the `acquisition` member it will carry, and is marked `over_budget` on the
/// final answer with it (register KI-276, round 2: before, the page was measured and marked
/// without it, and an answer one byte over `max_bytes` went unmarked).
fn review_change_within(
    params: &Value,
    allowed: &crate::roots::AllowedRoots,
    wording: Wording,
    least: usize,
) -> Result<Value, RpcError> {
    // Absent (or `null`) is the outline; a value that is not a string is refused, never read as
    // the outline (register KI-283); and any `view` outside the four names, a string or not, is
    // refused before Git is run or the repository is looked at (round 2, VIEWS-CL-8; closing 2,
    // VIEWS-CL-9: a string name was judged after the acquisition).
    // The first refusals keep their released order (the 0.10.0 transcript holds a server with no
    // roots asked for `view: "map"`): a missing `repo`, then a server that reads no repositories.
    str_param(params, "repo")?;
    if allowed.is_empty() {
        return Err(no_repositories());
    }
    let refused = |shown: &str| {
        RpcError::invalid_params(format!(
            "view must be outline, hunks, review or rank, not {}",
            deep_diff_forge_core::display_safe_bounded(shown, ECHO_BYTES)
        ))
    };
    let view = match optional_param(params, "view") {
        None => "outline",
        Some(Value::String(view))
            if matches!(view.as_str(), "outline" | "hunks" | "review" | "rank") =>
        {
            view.as_str()
        }
        Some(Value::String(other)) => return Err(refused(other)),
        Some(other) => return Err(refused(&other.to_string())),
    };
    let (review, acquisition) = acquire_change(params, allowed, wording)?;
    let page = || page_param(params, least);
    // The member as the answer writes it: `"acquisition":` and its value, and one comma.
    let bounds = crate::views::Bounds {
        least,
        reserve: "\"acquisition\":,".len()
            + deep_diff_forge_core::json_line_safe(&acquisition.to_string()).len(),
    };
    let paged = matches!(view, "outline" | "hunks");
    let mut answer = match view {
        "outline" => {
            crate::views::outline_within(&review, &page()?, bounds).map_err(|e| view_error(&e))?
        }
        "hunks" => crate::views::hunks_within(&review, &selection_param(params)?, &page()?, bounds)
            .map_err(|e| view_error(&e))?,
        "review" => review_document(&review)?,
        _ => rank_document(&review),
    };
    answer["acquisition"] = acquisition;
    if paged {
        crate::views::mark_over_budget(&mut answer, page()?.max_bytes);
    }
    Ok(answer)
}

/// `review.change`'s acquisition, for a caller that builds its own view of the change (MCP's
/// `review_change` diagnostics view, F5b): the sealed review of the selected change in an allowed
/// repository, under `require_files` and `require_hunks`, and the `acquisition` member that
/// names it. The params and the checks are `review.change`'s, every one of them.
///
/// # Errors
/// As `review.change`: an invalid param, a repository outside the allowed roots, a Git failure,
/// a passed deadline or a refused input contract. A parse failure of the patch Git wrote names
/// where it failed and none of its text ([`Engine::without_input_in_errors`]).
///
/// The roots are held at this call ([`crate::AllowedRoots::hold`]): a caller that serves many
/// calls holds its roots once and calls [`change_review_held`], so that a root replaced between
/// calls is refused (KI-027).
pub fn change_review(
    params: &Value,
    allowed: &[std::path::PathBuf],
) -> Result<(deep_diff_forge_patch::SealedReview, Value), RpcError> {
    let held = crate::roots::AllowedRoots::hold(allowed).map_err(|(root, e)| {
        RpcError::invalid_params(format!(
            "an allowed repository root is gone ({}): {e}",
            deep_diff_forge_core::display_safe(&root.to_string_lossy())
        ))
    })?;
    acquire_change(params, &held, Wording::WithoutInput)
}

/// [`change_review`] under roots held earlier: a repository under a root whose path no longer
/// names the directory it named when held is refused (KI-027).
///
/// # Errors
/// As [`change_review`].
pub fn change_review_held(
    params: &Value,
    allowed: &crate::roots::AllowedRoots,
) -> Result<(deep_diff_forge_patch::SealedReview, Value), RpcError> {
    acquire_change(params, allowed, Wording::WithoutInput)
}

/// The refusal of `review.change` under a root that no longer names the directory it named
/// when the server started (KI-027).
pub(crate) const ROOT_REPLACED: &str = "the root this server may read (--allow-repo) that holds it is no longer the directory the server was started with (it was removed, renamed or replaced since); restart the server to read what is there now";

/// The refusal of `review.change` on a server started with no `--allow-repo` root.
fn no_repositories() -> RpcError {
    RpcError::invalid_params("this server reads no repositories; start it with --allow-repo <path>")
}

/// [`change_review`] with the parse failure worded as `wording` says.
fn acquire_change(
    params: &Value,
    held: &crate::roots::AllowedRoots,
    wording: Wording,
) -> Result<(deep_diff_forge_patch::SealedReview, Value), RpcError> {
    use deep_diff_forge_patch::GitSelection;
    let repo = std::path::PathBuf::from(str_param(params, "repo")?);
    if held.is_empty() {
        return Err(no_repositories());
    }
    // The roots whose path names the held directory now, taken once for this request: every
    // directory checked below (the repository's, its Git and common directories, a submodule's,
    // the ceiling, the directories on the way) is checked against these and no other (round 1
    // of review, F2: a Git directory under a second root replaced since start was served).
    let live = held.live();
    let allowed: &[std::path::PathBuf] = &live;
    // A repo that does not resolve to a path under a root gets one answer whatever the cause, and
    // it names only the path as the client sent it: the errno and the resolved path told a client
    // of an allowed root whether any path exists, whether it may be read and where a link points
    // (MCP security assessment of 2026-12-01, F2).
    let sent = deep_diff_forge_core::display_safe_bounded(&repo.to_string_lossy(), ECHO_BYTES);
    let refused = |what: &str| {
        RpcError::invalid_params(format!(
            "repo {sent}{what} the roots this server may read (--allow-repo)"
        ))
    };
    // (a `..` is refused before anything is resolved: `R/../../etc/ssh/../../R` was answered
    // when the directory between exists, and refused when it does not; review of C1, Claude M1)
    let detour = repo
        .components()
        .any(|part| part == std::path::Component::ParentDir);
    let canonical = (!detour)
        .then(|| std::fs::canonicalize(&repo).ok())
        .flatten()
        .filter(|canonical| held.paths().iter().any(|root| canonical.starts_with(root)))
        .ok_or_else(|| refused(" does not resolve to a path under"))?;
    // A root is the directory its path named when the server started (KI-027): one removed,
    // renamed or replaced since is no root, whatever is at its path now.
    if !allowed.iter().any(|root| canonical.starts_with(root)) {
        return Err(RpcError::invalid_params(format!(
            "repo {sent}: {ROOT_REPLACED}"
        )));
    }
    let mut options = change_options(bool_param(params, "include_untracked")?);
    // Git looks for the repository no higher than the widest root that holds the path (lane C2
    // of 0.11.2, C2.2): a repository above the roots was found, and refused with words that told
    // a client a directory above the root is one.
    options.env.extend(ceiling(&canonical, allowed).ok_or_else(|| {
        RpcError::invalid_params(format!(
            "repo {sent}: the directory above this server's root holds a `:`, which Git's ceiling list (GIT_CEILING_DIRECTORIES) cannot name, so Git's search for the repository cannot be stopped at the root; name a root whose parent directory has no `:`"
        ))
    })?);
    let dirs = refuse_foreign_git_dirs(&canonical, allowed, &options).map_err(|why| match why {
        Foreign::Outside(what) => refused(&format!(": the repository's {what} is outside")),
        Foreign::Borrows => RpcError::invalid_params(
            "the repository borrows objects from another (objects/info/alternates), which this server does not read",
        ),
        Foreign::Inside(why) => inside_refusal(&sent, why),
        Foreign::NotAdmitted(refusal) => {
            RpcError::new(crate::protocol::GIT_FAILED, refusal.to_string())
        }
        Foreign::Descriptors(fixed) => RpcError::new(crate::protocol::GIT_FAILED, fixed),
        // (Git's words, and a path Git named with the system's error, are not repeated)
        Foreign::Undiscovered => RpcError::new(
            crate::protocol::GIT_FAILED,
            format!(
                "repo {sent}: Git could not name the repository's directories (not a Git repository, or Git refused or failed); {NOT_REPEATED} (`git rev-parse --show-toplevel`)"
            ),
        ),
    })?;
    // That was a Git stage of its own, under its own limit: past the client's deadline, the
    // acquisition is not started, so one request overruns its deadline by one stage at most
    // (C9), not two (production readiness 2026-11-04).
    crate::deadline::check()?;
    let selection = git_selection_param(params)?;
    // The effective configuration, listed once, before any Git command of the read but the
    // discovery: a hook defined in any scope refuses the read (lane CFGHOOK of 0.11.2, register
    // KI-429); the acquisition uses this listing's filters and lists no more before its first
    // command.
    let listed = deep_diff_forge_patch::configuration_listed(&dirs, &options)
        .map_err(|e| acquire_error(e, wording))?;
    crate::deadline::check()?;
    // A working-tree read reads each checked-out submodule's HEAD through that submodule's own
    // Git directory: it is looked at as the repository's own was (lane C2 of 0.11.2, C2.8).
    if selection == GitSelection::WorkingTree {
        refuse_foreign_submodules(&dirs, allowed, &options, (&sent, wording))?;
        crate::deadline::check()?;
    }
    // Every Git command of the acquisition runs with the Git directory and the top level the
    // check approved, and finds nothing again from the path asked for (lane C2 of 0.11.2, C2.2):
    // the top level is the checked one, under a root. Before the diff, the directories on the way
    // to every path it compares are looked at (lane C2.10 of 0.11.2, KI-297).
    let within = |dir: &std::path::Path| allowed.iter().any(|root| dir.starts_with(root));
    let acquisition =
        deep_diff_forge_patch::acquire_within_listed(&dirs, &selection, &options, &within, listed)
            .map_err(|e| acquire_error(e, wording))?
            .map_err(|why| inside_refusal(&sent, why))?;
    crate::deadline::check()?;
    let top = dirs.top;
    let captured = acquisition
        .diff()
        .capture()
        .map_err(|e| acquire_error(e, wording))?;
    let review = acquisition
        .diff()
        .sealed_review(&captured, env!("CARGO_PKG_VERSION"))
        .map_err(|e| acquire_error(e, wording))?;
    crate::deadline::check()?;
    let guards = deep_diff_forge_patch::InputGuards {
        files: bool_param(params, "require_files")?,
        hunks: bool_param(params, "require_hunks")?,
    };
    if let Some(refusal) = guards.refusal(review.files()) {
        let refused = deep_diff_forge_patch::ReviewError::Refused(refusal);
        return Err(RpcError::new(INPUT_CONTRACT_REFUSED, refused.to_string()));
    }
    let acquisition = json!({
        "repo": top.to_string_lossy(),
        "selection": params.get("selection"),
        "base": acquisition.base(),
        "target": acquisition.target(),
        "include_untracked": options.include_untracked,
        // An untracked directory Git would not list (a nested repository) is not in the files;
        // only the CLI's stderr said so, and a sealed review looked complete (bug hunt
        // 2026-10-28, H5-03).
        "omitted_untracked": acquisition
            .omitted_untracked()
            .iter()
            .map(deep_diff_forge_patch::GitPath::display_lossy)
            .collect::<Vec<_>>(),
    });
    Ok((review, acquisition))
}

/// A param the method does not take is refused, not ignored: a misspelt `require_file` passed an
/// empty review before (bug hunt 2026-10-28, H5-01). The names come from the method's own
/// published params, so `engine.methods` and this check cannot drift apart.
fn refuse_unknown_params(spec: &MethodSpec, params: &Value) -> Result<(), RpcError> {
    if let Some(params) = params.as_object()
        && let Some(unknown) = params
            .keys()
            .find(|key| !spec.param_names().any(|p| p == *key))
    {
        return Err(RpcError::invalid_params(format!(
            "{} takes no param '{}'",
            spec.name,
            deep_diff_forge_core::display_safe_bounded(unknown, 256)
        )));
    }
    Ok(())
}

/// Why [`refuse_foreign_git_dirs`] refuses a repository.
enum Foreign {
    /// This directory of the repository (its top level, Git directory or common Git directory)
    /// is outside the roots.
    Outside(&'static str),
    /// Its object store borrows another's (`objects/info/alternates`).
    Borrows,
    /// Git could not name its directories (Git's words are not repeated: review of C1).
    Undiscovered,
    /// The descriptor reading before a Git start refused it, in this fixed message
    /// ([`deep_diff_forge_patch::GitAcquireError::descriptor_refusal`]).
    Descriptors(&'static str),
    /// The Git version is not admitted (lane CFGHOOK of 0.11.2): no repository command ran.
    NotAdmitted(deep_diff_forge_core::git_admission::Refusal),
    /// The look inside its Git directories refused it ([`deep_diff_forge_patch::look_inside`]).
    Inside(deep_diff_forge_patch::Indirection),
}

/// The top level, the Git directory and the common directory must be inside an allowed root, and
/// the object store must not borrow another's: a `.git` file can point a worktree inside the
/// root at a repository outside it (bug hunt 2026-10-28, H2-02). [`Foreign::Outside`] names which
/// of them is outside, and not the path Git resolved: that told a client where a repository's
/// `.git` file or a link in it points outside the roots (MCP security assessment of 2026-12-01,
/// F2). Then, before the first Git command that reads content, the enumerated static layouts in
/// which a path of the repository sends Git out of those directories are refused
/// ([`deep_diff_forge_patch::look_inside`]: links, FIFOs and devices under them, a `.git` that is
/// a link, an unknown ref storage; lane C2 of 0.11.2, C2.1: `objects` and `refs` linked to a
/// repository outside the roots put its history in the answer). A look followed by a use: what
/// a writer under the root changes after it is read (`SECURITY.md`'s threat table, L3b).
///
/// The first Git process, `repository_dirs`'s `git rev-parse`, runs before the look, from the
/// path asked for: it reads, in each directory it walks up through, the `.git` it finds (a
/// directory, or a file that names one), and of the Git directory it settles on `HEAD`,
/// `commondir`, `config` with what it includes, and `config.worktree` where the repository turns
/// it on; it checks that `objects` and `refs` exist. Its answer is the three directories, each
/// checked here, and none of its words reach a client: a link among those files can steer only
/// those three paths before the look refuses it. A FIFO in place of `config` holds that process
/// until its time limit (30 s for `review.change`), and the answer is the one sentence of
/// [`Foreign::Undiscovered`] (measured with Git 2.56.1).
fn refuse_foreign_git_dirs(
    repo: &std::path::Path,
    allowed: &[std::path::PathBuf],
    options: &deep_diff_forge_patch::GitAcquireOptions,
) -> Result<deep_diff_forge_patch::RepositoryDirs, Foreign> {
    let dirs = deep_diff_forge_patch::repository_dirs(repo, options).map_err(|e| match e {
        deep_diff_forge_patch::GitAcquireError::GitNotAdmitted(refusal) => {
            Foreign::NotAdmitted(refusal)
        }
        e => e
            .descriptor_refusal()
            .map_or(Foreign::Undiscovered, Foreign::Descriptors),
    })?;
    for (what, dir) in [
        ("top level", &dirs.top),
        ("Git directory", &dirs.git_dir),
        ("common Git directory", &dirs.common_dir),
    ] {
        if !allowed.iter().any(|root| dir.starts_with(root)) {
            return Err(Foreign::Outside(what));
        }
    }
    // The look comes first: an `objects` that is a link would have the alternates' answer
    // depend on a file outside the roots (review of C2 part one, C2-CL-L1). (`has_alternates`
    // was taken by `repository_dirs` with one `stat` through such a link; no answer uses it
    // before the look.)
    deep_diff_forge_patch::look_inside(&dirs, options).map_err(Foreign::Inside)?;
    if dirs.has_alternates {
        return Err(Foreign::Borrows);
    }
    Ok(dirs)
}

/// The `selection` of a `review.change` request (and its `range`).
fn git_selection_param(params: &Value) -> Result<deep_diff_forge_patch::GitSelection, RpcError> {
    use deep_diff_forge_patch::GitSelection;
    Ok(match str_param(params, "selection")?.as_str() {
        "staged" => GitSelection::Staged,
        "working_tree" => GitSelection::WorkingTree,
        "range" => GitSelection::parse_range(&str_param(params, "range")?)
            .map_err(|e| RpcError::invalid_params(e.to_string()))?,
        other => {
            return Err(RpcError::invalid_params(format!(
                "selection must be staged, working_tree or range, not {}",
                deep_diff_forge_core::display_safe_bounded(other, ECHO_BYTES)
            )));
        }
    })
}

/// Before a working-tree read: refused where a checked-out submodule's Git directory lies outside
/// the roots, or the look at it does not pass ([`deep_diff_forge_patch::look_at_submodules`],
/// lane C2 of 0.11.2, C2.8). `said`: the path as sent, and how Git's failures are worded.
fn refuse_foreign_submodules(
    dirs: &deep_diff_forge_patch::RepositoryDirs,
    allowed: &[std::path::PathBuf],
    options: &deep_diff_forge_patch::GitAcquireOptions,
    (sent, wording): (&str, Wording),
) -> Result<(), RpcError> {
    let within = |dir: &std::path::Path| allowed.iter().any(|root| dir.starts_with(root));
    match deep_diff_forge_patch::look_at_submodules(dirs, options, &within)
        .map_err(|e| acquire_error(e, wording))?
    {
        Ok(()) => Ok(()),
        Err(_) => Err(RpcError::invalid_params(submodule_refusal(sent))),
    }
}

/// What `review.change` says of a repository a look refused ([`deep_diff_forge_patch::look_inside`],
/// [`deep_diff_forge_patch::look_at_submodules`], [`deep_diff_forge_patch::acquire_within`]): one
/// fixed sentence each, naming no path but the one sent (lane C2 of 0.11.2, C2.1; lane C2.10).
fn inside_refusal(sent: &str, why: deep_diff_forge_patch::Indirection) -> RpcError {
    use deep_diff_forge_patch::Indirection;
    RpcError::invalid_params(match why {
        Indirection::Link => format!(
            "repo {sent}: the repository's Git directory holds a symbolic link (as `git-new-workdir` makes), a FIFO or a device, which this server does not read through"
        ),
        Indirection::RefStorage => format!(
            "repo {sent}: the repository's Git directory contains a reftable/tables.list entry, which this server does not inspect"
        ),
        Indirection::Submodule => submodule_refusal(sent),
        Indirection::Unlooked => format!(
            "repo {sent}: the repository's Git directory could not be looked through within this server's bounds (its entries, their depth, the time limit, or an entry that cannot be read)"
        ),
        Indirection::LinkOnTheWay => format!(
            "repo {sent}: a directory on the way to a path this read compares is a symbolic link that resolves outside the roots this server may read (--allow-repo), or does not resolve, and Git would read that directory's .gitattributes through it, so this server refuses the read"
        ),
        Indirection::WayUnlooked => format!(
            "repo {sent}: the directories on the way to the paths this read compares could not be looked at within this server's bounds (the time limit, or an entry that cannot be read), so this server refuses the read"
        ),
        Indirection::Nested => format!(
            "repo {sent}: an untracked directory holds a .git that leads outside the roots this server may read (--allow-repo), does not resolve, or cannot be read, and Git's listing of untracked files would read it, so this server refuses the read with untracked files: ignore that directory, or review without untracked files"
        ),
        Indirection::NestedEntry => format!(
            "repo {sent}: an untracked nested repository's Git directory holds a HEAD or commondir that is not a regular file (a symbolic link where Git reads a file, a FIFO, a socket, a directory or a device), which this server does not read through, so it refuses the read with untracked files: make it a regular file, ignore that directory, or review without untracked files"
        ),
        Indirection::NestedUnlooked => format!(
            "repo {sent}: the untracked directories Git's listing would look into could not be looked at within this server's bounds (250,000 entered directories, more than 64 MiB for the index's directory names and lookup tables, an index listing this server does not read, the time limit, an entry whose metadata cannot be inspected, or Git's ignore rules could not be asked), so this server refuses the read with untracked files: ignore that directory, restore its search permission, or review without untracked files"
        ),
        Indirection::UntrackedUnlooked => format!(
            "repo {sent}: an untracked entry or its target could not be inspected (for example, its full path may be too long for this system, or access to its target may be denied), so this server refuses the read with untracked files: ignore the entry, remove it, or review without untracked files; shortening the path helps only when length is the cause"
        ),
        Indirection::UntrackedPipe => format!(
            "repo {sent}: an untracked entry is a FIFO or a symbolic link to one, which Git would read through instead of reviewing the link as a link, so this server refuses the read with untracked files: ignore it, remove it, or stage it (a staged link is reviewed as a link)"
        ),
    })
}

/// What `review.change` says of a repository with a submodule whose Git directory it could not
/// verify (lane C2 of 0.11.2, C2.8; review of part two, ruling 3 row 4): one fixed sentence that
/// claims only what the look knows, naming only the path as sent.
fn submodule_refusal(sent: &str) -> String {
    format!(
        "repo {sent}: this server could not verify a submodule's Git directory within the allowed roots and its verification rules, so it refuses the working-tree review."
    )
}

/// `GIT_CEILING_DIRECTORIES` for a request whose path `repo` lies under `allowed`: the directory
/// above the widest root that holds it (Git looks in that root, not above it), then the ceiling
/// the server was started with. `None` where that directory's path holds a `:`, which Git reads
/// as a separator of the list (measured with Git 2.56.1: such an entry stops nothing); a root of
/// `/` has nothing above it.
fn ceiling(
    repo: &std::path::Path,
    allowed: &[std::path::PathBuf],
) -> Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
    use std::os::unix::ffi::OsStrExt as _;
    let widest = allowed
        .iter()
        .filter(|root| repo.starts_with(root))
        .min_by_key(|root| root.components().count())?;
    let mut list = std::ffi::OsString::new();
    if let Some(above) = widest.parent() {
        if above.as_os_str().as_bytes().contains(&b':') {
            return None;
        }
        list.push(above.as_os_str());
    }
    if let Some(inherited) = callers_ceiling().filter(|inherited| !inherited.is_empty()) {
        if !list.is_empty() {
            list.push(":");
        }
        list.push(inherited);
    }
    Some(if list.is_empty() {
        Vec::new()
    } else {
        vec![(std::ffi::OsString::from("GIT_CEILING_DIRECTORIES"), list)]
    })
}

/// The `GIT_CEILING_DIRECTORIES` the server was started with: a user's ceiling stays one.
#[expect(
    clippy::disallowed_methods,
    reason = "the Git-ceiling door: the server's own ceiling is kept after the root's"
)]
fn callers_ceiling() -> Option<std::ffi::OsString> {
    std::env::var_os("GIT_CEILING_DIRECTORIES")
}

/// The acquisition options of `review.change`: the shorter Git time limit, and untracked files
/// only when asked for.
fn change_options(include_untracked: bool) -> deep_diff_forge_patch::GitAcquireOptions {
    deep_diff_forge_patch::GitAcquireOptions {
        include_untracked,
        time_limit: REVIEW_CHANGE_GIT_LIMIT,
        ..deep_diff_forge_patch::GitAcquireOptions::default()
    }
}

/// A refused view is a mistake in the request (budget, cursor, address or path).
fn view_error(error: &crate::views::ViewError) -> RpcError {
    RpcError::invalid_params(error.to_string())
}

/// An optional param: `None` when it is absent or `null`, alike for every optional param of every
/// method and of MCP's tools (register KI-282: `cursor: null` was absent, `max_bytes: null` and
/// `view: null` were not).
#[must_use]
pub fn optional_param<'a>(params: &'a Value, key: &str) -> Option<&'a Value> {
    params.get(key).filter(|value| !value.is_null())
}

/// A JSON number that is a whole number, as a schema's `integer` reads it: `4096` and `4096.0`
/// alike (register KI-282: `4096.0` was refused as "must be an integer"). `Some(Ok(n))` when it
/// fits a `u64`; `Some(Err(text))`, its decimal text, when it does not (below zero, or 2^64 and
/// above, which a JSON reader holds as a float); `None` for anything else (a fraction, a string).
#[must_use]
pub fn whole_number(value: &Value) -> Option<Result<u64, String>> {
    let Value::Number(number) = value else {
        return None;
    };
    if let Some(n) = number.as_u64() {
        return Some(Ok(n));
    }
    if let Some(n) = number.as_i64() {
        return Some(Err(n.to_string()));
    }
    let float = number
        .as_f64()
        .filter(|f| f.is_finite() && f.fract() == 0.0)?;
    if float == 0.0 {
        return Some(Ok(0));
    }
    let text = format!("{float:.0}");
    Some(text.parse::<u64>().map_err(|_| text))
}

/// `max_bytes` and `cursor` for a view or a diagnostics page; absent (or `null`) means the default
/// budget and the first page. A whole number outside the method's range, from `least` to
/// [`crate::views::MAX_MAX_BYTES`], is refused in the words the pager uses for one, whatever its
/// size (`max_bytes 18446744073709551616 is outside 1024..=16777216`; it was "must be a
/// non-negative integer" above 2^64 - 1 and below 0); a value that is not a whole number keeps
/// the released words.
fn page_param(params: &Value, least: usize) -> Result<crate::views::Page, RpcError> {
    let outside = |text: &str| {
        RpcError::invalid_params(format!(
            "max_bytes {text} is outside {least}..={}",
            crate::views::MAX_MAX_BYTES
        ))
    };
    let max_bytes = match optional_param(params, "max_bytes") {
        None => crate::views::DEFAULT_MAX_BYTES,
        Some(value) => match whole_number(value) {
            Some(Ok(n)) => usize::try_from(n).map_err(|_| outside(&n.to_string()))?,
            Some(Err(text)) => return Err(outside(&text)),
            None => {
                return Err(RpcError::invalid_params(
                    "param 'max_bytes' must be a non-negative integer",
                ));
            }
        },
    };
    let cursor = match optional_param(params, "cursor") {
        None => None,
        Some(Value::String(cursor)) => Some(cursor.clone()),
        Some(_) => return Err(RpcError::invalid_params("param 'cursor' must be a string")),
    };
    Ok(crate::views::Page { max_bytes, cursor })
}

/// `addresses` or `paths` (not both) for `review.hunks`; neither means every hunk.
fn selection_param(params: &Value) -> Result<crate::views::Selection, RpcError> {
    let list = |key: &str| -> Result<Option<Vec<String>>, RpcError> {
        match optional_param(params, key) {
            None => Ok(None),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| {
                    item.as_str().map(str::to_owned).ok_or_else(|| {
                        RpcError::invalid_params(format!(
                            "param '{key}' must be an array of strings"
                        ))
                    })
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Some),
            Some(_) => Err(RpcError::invalid_params(format!(
                "param '{key}' must be an array of strings"
            ))),
        }
    };
    match (list("addresses")?, list("paths")?) {
        (Some(_), Some(_)) => Err(RpcError::invalid_params(
            "pass addresses or paths, not both",
        )),
        (Some(addresses), None) => Ok(crate::views::Selection::Addresses(addresses)),
        (None, Some(paths)) => Ok(crate::views::Selection::Paths(paths)),
        (None, None) => Ok(crate::views::Selection::All),
    }
}

fn str_param(params: &Value, key: &str) -> Result<String, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| RpcError::invalid_params(format!("missing string param '{key}'")))
}

/// `diff.rank`: the `deep-diff-forge.rank.v0` document the CLI's `--stdin-patch --rank --json`
/// prints for the same patch, sealed like it. `diff.plan` returns only the bare ranking, which
/// cannot say which bytes it ranked; MCP's `rank_patch` answered with that unsealed array. The
/// value is the one renderer's bytes parsed ([`deep_diff_forge_graph::RankDocument`]), so it
/// cannot differ from what the CLI prints; the additive member `canonical_json` holds those exact
/// bytes, newline included, for a client that seals or compares bytes (S3.15).
fn rank_document(review: &deep_diff_forge_patch::SealedReview) -> Value {
    let ranked = rank(review.files());
    let seal = review.seal();
    let bytes = deep_diff_forge_graph::RankDocument {
        seal,
        ranked: &ranked,
    }
    .to_json();
    let mut document = parsed(&bytes);
    document["canonical_json"] = Value::String(bytes);
    document
}

/// The bare ranking of `diff.plan` and `session.snapshot`: the document's entries, parsed.
fn ranked_json(ranked: &[RankedFile]) -> Value {
    parsed(&deep_diff_forge_graph::ranked_array_json(ranked))
}

/// The value of JSON the one renderer wrote (it always parses; `null` if it ever did not).
fn parsed(rendered: &str) -> Value {
    serde_json::from_str(rendered).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{METHOD_NOT_FOUND, parse_request};

    fn call(line: &str, engine: &Engine) -> Result<Value, RpcError> {
        let req = parse_request(line)?;
        dispatch(&req, engine)
    }

    /// SECURITY.md (daemon): "Only the session table is locked, and only for bookkeeping;
    /// parsing, ranking and Git run outside it." Read from this file's source, as no seam can
    /// stop a request inside its parse or its ranking: the engine has one lock, the session
    /// table's; every place it is taken is one of the six below, each a single statement whose
    /// guard ends at its `;` or a block of table bookkeeping that names no parse, rank, Git or
    /// review work; and `session.open` parses before it takes the table. A new place that takes
    /// the table fails here until it is added, so it is read once. That requests run in parallel
    /// is held by `serve::tests::a_running_request_does_not_block_another`.
    #[test]
    fn the_session_table_is_the_one_lock_and_is_held_for_bookkeeping_only() {
        let source = include_str!("handler.rs");
        let production = &source[..source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("the test module")];
        assert_eq!(
            (
                production.matches("Mutex<").count(),
                production.matches("RwLock").count(),
                production.matches("sessions.lock()").count()
            ),
            (1, 0, 1),
            "the engine has a lock other than the session table's"
        );
        let sites: Vec<&str> = production
            .lines()
            .map(str::trim)
            .filter(|line| line.contains(".sessions()"))
            .collect();
        assert_eq!(
            sites,
            [
                "self.sessions().entries.len()",
                "let _table = self.sessions();",
                "let files = engine.sessions().snapshot_files(&id);",
                "let closed = engine.sessions().close_session(&id);",
                "let mut table = engine.sessions();",
                "let table = engine.sessions();",
            ],
            "the session table is taken somewhere new, or held past one statement"
        );
        for site in [
            "let mut table = engine.sessions();",
            "let table = engine.sessions();",
        ] {
            let from = production.find(site).expect("a block site");
            let block = &production[from..];
            let block = &block[..block.find("\n    };").expect("the block's end")];
            for work in [
                "parse", "rank", "git", "Git", "review", "sealed", "deadline",
            ] {
                assert!(
                    !block.contains(work),
                    "the session table is held across `{work}`:\n{block}"
                );
            }
        }
        let open = &production[production.find("fn session_open(").expect("session_open")..];
        let open = &open[..open.find("\n}\n").expect("its end")];
        assert!(
            matches!(
                (open.find("parse_patch_param("), open.find("engine.sessions()")),
                (Some(parse), Some(table)) if parse < table
            ),
            "session.open takes the session table before it parses:\n{open}"
        );
    }

    /// Production readiness 2026-11-04: past its deadline, `review.change` starts no acquisition
    /// after the foreign-Git-directory check, which is a Git stage of its own, so one request
    /// overruns its deadline by one stage at most. The range names no commit: an acquisition that
    /// ran fails as Git or the selection does, never as a stopped request.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: makes a Git repository and reads the clock"
    )]
    fn review_change_past_its_deadline_starts_no_acquisition() {
        let scratch = deep_diff_forge_testkit::Scratch::new("change-deadline");
        let root = scratch.path().to_path_buf();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(init.status.success());
        let allowed = vec![std::fs::canonicalize(&root).unwrap()];
        let params = serde_json::json!({
            "repo": root.to_str().unwrap(),
            "selection": "range",
            "range": "no-such-ref..HEAD",
        });
        // Control: with time left, the acquisition runs and refuses the range.
        let ran = review_change(&params, &allowed, Wording::Released).unwrap_err();
        assert_ne!(ran.code, RESOURCE_EXHAUSTED, "{}", ran.message);
        let stopped = crate::deadline::within(crate::metrics::now(), || {
            review_change(&params, &allowed, Wording::Released)
        })
        .unwrap_err();
        assert_eq!(
            (stopped.code, stopped.message.contains("deadline")),
            (RESOURCE_EXHAUSTED, true),
            "{}",
            stopped.message
        );
    }

    /// S3.27.f parity (handed over by lane A of W1): a changed file whose name is not UTF-8 is
    /// refused as the change's own input, code 4 as the command line's exit 4, not 3 (retry).
    ///
    /// Twice: the name in Git's objects alone (two commits made through the index, read as a
    /// range; no file system is asked about the name), and the name on disk in the working
    /// tree. macOS's APFS refuses a name that is not UTF-8 (EILSEQ, 92): there the first case
    /// stands and the second says it is skipped.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "test: makes a Git repository")]
    fn a_non_utf8_file_name_is_a_change_input_refusal() {
        use std::os::unix::ffi::OsStrExt as _;
        let name = std::ffi::OsStr::from_bytes(b"caf\xe9.rs");
        // Git in `root`, its stdout; `name` follows the arguments when asked for.
        let git = |root: &std::path::Path, args: &[&str], named: bool| {
            let out = std::process::Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
                .args(args)
                .args(named.then_some(name))
                .current_dir(root)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let refused = |root: &std::path::Path, params: &serde_json::Value| {
            let roots = [root.to_path_buf()];
            let error = review_change(params, &roots, Wording::Released).unwrap_err();
            assert_eq!(error.code, PATCH_PARSE_FAILED, "{}", error.message);
            assert!(
                error.message.contains("a file name that is not UTF-8"),
                "{}",
                error.message
            );
        };

        let scratch = deep_diff_forge_testkit::Scratch::new("change-latin-index");
        let root = std::fs::canonicalize(scratch.path()).unwrap();
        git(&root, &["init", "-q"], false);
        let mut parent = String::new();
        for text in ["fn a() {}\n", "fn b() {}\n"] {
            let source = root.join(".git/text");
            std::fs::write(&source, text).unwrap();
            let blob = git(
                &root,
                &["hash-object", "-w", source.to_str().unwrap()],
                false,
            );
            git(
                &root,
                &["update-index", "--add", "--cacheinfo", "100644", &blob],
                true,
            );
            let tree = git(&root, &["write-tree"], false);
            let mut commit = vec!["commit-tree", tree.as_str(), "-m", "c"];
            if !parent.is_empty() {
                commit.extend(["-p", parent.as_str()]);
            }
            parent = git(&root, &commit, false);
        }
        git(&root, &["update-ref", "HEAD", &parent], false);
        let range = serde_json::json!({"repo": root.to_str().unwrap(), "selection": "range", "range": "HEAD~1..HEAD"});
        refused(&root, &range);

        let scratch = deep_diff_forge_testkit::Scratch::new("change-latin");
        let root = std::fs::canonicalize(scratch.path()).unwrap();
        let file = root.join(name);
        git(&root, &["init", "-q"], false);
        if let Err(e) = std::fs::write(&file, b"fn a() {}\n") {
            assert!(
                cfg!(target_os = "macos") && e.raw_os_error() == Some(92),
                "{e}"
            );
            println!(
                "skipped: the name on disk: the file system refuses a name that is not UTF-8 ({e})"
            );
            return;
        }
        git(&root, &["add", "-A"], false);
        git(
            &root,
            &["commit", "-q", "--no-gpg-sign", "-m", "base"],
            false,
        );
        std::fs::write(&file, b"fn b() {}\n").unwrap();
        let params =
            serde_json::json!({"repo": root.to_str().unwrap(), "selection": "working_tree"});
        refused(&root, &params);
    }

    /// `review.change` stops Git after 30 s and reads untracked files only when asked.
    #[test]
    fn review_change_options_bound_git() {
        assert_eq!(REVIEW_CHANGE_GIT_LIMIT, std::time::Duration::from_secs(30));
        let on = change_options(true);
        assert_eq!(
            (on.include_untracked, on.time_limit),
            (true, REVIEW_CHANGE_GIT_LIMIT)
        );
        assert!(!change_options(false).include_untracked);
    }

    /// A request holds its line's bytes of the in-flight budget; a Git acquisition holds at least
    /// the patch budget, since Git's output can be larger than its request line.
    #[test]
    fn each_method_weighs_its_work() {
        let budget = deep_diff_forge_patch::DEFAULT_BYTE_BUDGET;
        assert_eq!(Work::Request.weight(123), 123);
        assert_eq!(Work::GitAcquisition.weight(123), budget);
        assert_eq!(Work::GitAcquisition.weight(budget + 1), budget + 1);
        let request = |method: &str| Request {
            jsonrpc: "2.0".into(),
            id: Value::Null,
            method: method.into(),
            params: Value::Null,
        };
        assert_eq!(request_weight(&request("diff.rank"), 77), 77);
        assert_eq!(request_weight(&request("review.change"), 77), budget);
        assert_eq!(request_weight(&request("no.such"), 77), 77);
        let git: Vec<_> = METHODS
            .iter()
            .filter(|m| m.work == Work::GitAcquisition)
            .map(|m| m.name)
            .collect();
        assert_eq!(git, ["review.change"], "only review.change runs Git");
    }

    /// The allowed roots are kept canonical, and a root that does not exist is refused.
    #[test]
    fn allowed_repositories_are_canonical_and_must_exist() {
        let scratch = deep_diff_forge_testkit::Scratch::new("allow");
        let root = scratch.path().to_path_buf();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let engine = Engine::new()
            .allowing_repos(&[root.join("sub").join("..")])
            .unwrap();
        assert_eq!(
            engine.allowed_repos.paths(),
            [std::fs::canonicalize(&root).unwrap()]
        );
        let missing = root.join("missing");
        let Err((named, _)) = Engine::new().allowing_repos(std::slice::from_ref(&missing)) else {
            panic!("a missing root was allowed");
        };
        assert_eq!(named, missing);
    }

    #[test]
    fn the_log_format_is_text_unless_set() {
        use crate::log::LogFormat;
        assert_eq!(Engine::new().log_format(), LogFormat::Text);
        assert_eq!(
            Engine::new().with_log_format(LogFormat::Json).log_format(),
            LogFormat::Json
        );
    }

    #[test]
    fn new_engine_is_running_with_no_sessions() {
        let e = Engine::new();
        assert!(e.is_running());
        assert_eq!(e.session_count(), 0);
    }

    #[test]
    fn health_reports_ok() {
        let e = Engine::new();
        let v = call(r#"{"id":1,"method":"daemon.health"}"#, &e).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["protocol"], PROTOCOL_VERSION);
        assert!(v["pid"].as_u64().unwrap() > 0);
    }

    #[test]
    fn initialize_reports_server() {
        let e = Engine::new();
        let v = call(r#"{"method":"engine.initialize"}"#, &e).unwrap();
        assert_eq!(v["server"], "deep-diff-forge");
    }

    #[test]
    fn status_reports_running_and_sessions() {
        let e = Engine::new();
        let v = call(r#"{"method":"daemon.status"}"#, &e).unwrap();
        assert_eq!(v["running"], true);
        assert_eq!(v["sessions"], 0);
    }

    #[test]
    fn shutdown_clears_running() {
        let e = Engine::new();
        let v = call(r#"{"method":"daemon.shutdown"}"#, &e).unwrap();
        assert_eq!(v["stopping"], true);
        assert!(!e.is_running());
    }

    #[test]
    fn unknown_method_is_method_not_found() {
        let e = Engine::new();
        let err = call(r#"{"method":"no.such"}"#, &e).unwrap_err();
        assert_eq!(err.code, METHOD_NOT_FOUND);
    }

    #[test]
    fn diff_plan_ranks_files() {
        let e = Engine::new();
        let line = r#"{"method":"diff.plan","params":{"patch":"--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"}}"#;
        let v = call(line, &e).unwrap();
        assert!(v.is_array());
        assert_eq!(v[0]["path"], "src/lib.rs");
        assert!(
            v[0]["signals"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s == "public_api_surface")
        );
    }

    /// Lane M: `diff.diagnostics` words a parse failure without the patch's text on every engine;
    /// the protocol-2 methods keep the released message, which quotes the line, unless the engine
    /// is built `without_input_in_errors` (MCP's in-process engine).
    #[test]
    fn a_parse_failure_names_no_patch_text_where_a_model_reads_it() {
        let marker = "zq7MARKER";
        let methods = [
            "diff.plan",
            "diff.compute",
            "diff.rank",
            "diff.diagnostics",
            "review.outline",
            "review.hunks",
            "session.open",
        ];
        let socket = Engine::new();
        let in_process = Engine::new().without_input_in_errors();
        for patch in [
            format!("--- a/x\n+++ b/x\n@@ -1,{marker} +1 @@\n-a\n+b\n"),
            format!("--- a/x\n+++ b/x\n+{marker}\n"),
            format!("--- a/x\n+++ b/x\n@@ -1,1 +0,0 @@\n+{marker}\n"),
        ] {
            for method in methods {
                let line = json!({"method": method, "params": {"patch": patch}}).to_string();
                let released = call(&line, &socket).unwrap_err();
                let worded = call(&line, &in_process).unwrap_err();
                assert_eq!(released.code, PATCH_PARSE_FAILED, "{method}");
                assert_eq!(worded.code, PATCH_PARSE_FAILED, "{method}");
                assert!(
                    !worded.message.contains(marker),
                    "{method}: {}",
                    worded.message
                );
                assert!(worded.message.contains(" at line "), "{}", worded.message);
                if method == "diff.diagnostics" {
                    assert_eq!(released.message, worded.message, "{method}");
                } else {
                    assert!(released.message.contains(marker), "{method}: released");
                }
            }
            let findings =
                json!({"method": "findings.verify", "params": {"patch": patch, "findings": []}});
            let worded = call(&findings.to_string(), &in_process).unwrap_err();
            assert!(!worded.message.contains(marker), "{}", worded.message);
        }
        // The patch Git wrote for `review.change` (MCP's `change_review`): the same rule.
        let git = || {
            deep_diff_forge_patch::GitAcquireError::Parse(
                deep_diff_forge_patch::PatchParseError::MalformedHunkHeader {
                    line_number: 9,
                    text: format!("@@ -1,{marker} +1 @@"),
                },
            )
        };
        let released = acquire_error(git(), Wording::Released);
        let worded = acquire_error(git(), Wording::WithoutInput);
        assert!(released.message.contains(marker), "{}", released.message);
        assert_eq!(worded.code, PATCH_PARSE_FAILED);
        assert!(
            worded.message.starts_with(
                "authoritative patch failed to parse: malformed hunk header at line 9: "
            ),
            "{}",
            worded.message
        );
        assert!(!worded.message.contains(marker), "{}", worded.message);
    }

    #[test]
    fn diff_plan_missing_patch_is_invalid_params() {
        let e = Engine::new();
        let err = call(r#"{"method":"diff.plan","params":{}}"#, &e).unwrap_err();
        assert_eq!(err.code, crate::protocol::INVALID_PARAMS);
    }

    #[test]
    fn diff_plan_bad_patch_is_parse_failed() {
        let e = Engine::new();
        let line = r#"{"method":"diff.plan","params":{"patch":"--- a/x\n+++ b/x\n+stray\n"}}"#;
        let err = call(line, &e).unwrap_err();
        assert_eq!(err.code, PATCH_PARSE_FAILED);
    }

    #[test]
    fn session_open_returns_id_and_count() {
        let e = Engine::new();
        let line = r#"{"method":"session.open","params":{"patch":"--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"}}"#;
        let v = call(line, &e).unwrap();
        assert_eq!(v["session"], "s1");
        assert_eq!(v["files"], 1);
        assert_eq!(e.session_count(), 1);
    }

    #[test]
    fn session_ids_increment() {
        let e = Engine::new();
        let line = r#"{"method":"session.open","params":{"patch":"--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"}}"#;
        let a = call(line, &e).unwrap();
        let b = call(line, &e).unwrap();
        assert_eq!(a["session"], "s1");
        assert_eq!(b["session"], "s2");
    }

    #[test]
    fn session_snapshot_returns_ranked() {
        let e = Engine::new();
        let open = r#"{"method":"session.open","params":{"patch":"--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"}}"#;
        let opened = call(open, &e).unwrap();
        let id = opened["session"].as_str().unwrap();
        let snap = call(
            &format!(r#"{{"method":"session.snapshot","params":{{"session":"{id}"}}}}"#),
            &e,
        )
        .unwrap();
        assert_eq!(snap[0]["path"], "src/lib.rs");
    }

    #[test]
    fn snapshot_unknown_session_is_error() {
        let e = Engine::new();
        let err = call(
            r#"{"method":"session.snapshot","params":{"session":"nope"}}"#,
            &e,
        )
        .unwrap_err();
        assert_eq!(err.code, SESSION_NOT_FOUND);
    }

    #[test]
    fn session_close_removes_session() {
        let e = Engine::new();
        let open = r#"{"method":"session.open","params":{"patch":"--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"}}"#;
        let id = call(open, &e).unwrap()["session"]
            .as_str()
            .unwrap()
            .to_string();
        let closed = call(
            &format!(r#"{{"method":"session.close","params":{{"session":"{id}"}}}}"#),
            &e,
        )
        .unwrap();
        assert_eq!(closed["closed"], true);
        assert_eq!(e.session_count(), 0);
    }

    #[test]
    fn closing_unknown_session_is_false_not_error() {
        let e = Engine::new();
        let v = call(
            r#"{"method":"session.close","params":{"session":"ghost"}}"#,
            &e,
        )
        .unwrap();
        assert_eq!(v["closed"], false);
    }

    #[test]
    fn health_session_count_tracks_opens() {
        let e = Engine::new();
        let open = r#"{"method":"session.open","params":{"patch":"--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"}}"#;
        call(open, &e).unwrap();
        let v = call(r#"{"method":"daemon.health"}"#, &e).unwrap();
        assert_eq!(v["sessions"], 1);
    }

    #[test]
    fn default_engine_matches_new() {
        let e = Engine::default();
        assert!(e.is_running());
        assert_eq!(e.session_count(), 0);
    }

    #[test]
    fn retained_byte_budget_evicts_lru_sessions() {
        let mut e = Sessions::new();
        let files =
            deep_diff_forge_patch::parse("--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n")
                .unwrap();
        let one_session = estimated_session_bytes(&files);
        e.max_retained_bytes = one_session;

        let first = e.open_session(SessionPayload::new(files.clone())).unwrap();
        let second = e.open_session(SessionPayload::new(files)).unwrap();
        assert_eq!(e.entries.len(), 1);
        assert!(e.snapshot_files(&first).is_none());
        assert!(e.snapshot_files(&second).is_some());
        assert!(e.retained_bytes <= e.max_retained_bytes);
    }

    #[test]
    fn oversized_session_is_rejected_without_eviction() {
        let mut e = Sessions::new();
        let files =
            deep_diff_forge_patch::parse("--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n")
                .unwrap();
        e.max_retained_bytes = estimated_session_bytes(&files).saturating_sub(1);
        let err = e.open_session(SessionPayload::new(files)).unwrap_err();
        assert_eq!(err.code, RESOURCE_EXHAUSTED);
        assert_eq!(e.entries.len(), 0);
    }

    #[test]
    fn session_param_must_be_string() {
        let e = Engine::new();
        let err = call(
            r#"{"method":"session.snapshot","params":{"session":123}}"#,
            &e,
        )
        .unwrap_err();
        assert_eq!(err.code, crate::protocol::INVALID_PARAMS);
    }

    #[test]
    fn diff_plan_empty_patch_is_empty_array() {
        let e = Engine::new();
        let v = call(r#"{"method":"diff.plan","params":{"patch":""}}"#, &e).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 0);
    }

    // -------------------------------------------------------------------------
    // F3: bounded LRU session tests (fail-before/pass-after)
    // -------------------------------------------------------------------------

    // Minimal valid patch for session.open.
    const OPEN_LINE: &str = r#"{"method":"session.open","params":{"patch":"--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"}}"#;

    // F3-T1: session count is bounded at MAX_SESSIONS.
    // Open MAX_SESSIONS + 5 sessions; the count must stay exactly at the cap.
    #[test]
    fn sessions_are_bounded() {
        let e = Engine::new();
        for _ in 0..(super::MAX_SESSIONS + 5) {
            call(OPEN_LINE, &e).expect("session.open");
        }
        assert_eq!(
            e.session_count(),
            super::MAX_SESSIONS,
            "session_count must not exceed MAX_SESSIONS"
        );
    }

    // F3-T2: LRU eviction retains the most-recently-accessed session.
    // Fill the engine to capacity, then access (snapshot) the first session
    // ("s1") to refresh its tick. Open one more session (triggering eviction).
    // "s1" must survive because it was recently accessed; an untouched session
    // must be the one evicted.
    #[test]
    fn lru_evicts_least_recently_used() {
        let e = Engine::new();
        // Fill to MAX_SESSIONS.
        for _ in 0..super::MAX_SESSIONS {
            call(OPEN_LINE, &e).expect("session.open");
        }
        assert_eq!(e.session_count(), super::MAX_SESSIONS);

        // Access s1 to refresh its LRU tick — it must NOT be evicted next.
        let snap = call(
            r#"{"method":"session.snapshot","params":{"session":"s1"}}"#,
            &e,
        );
        assert!(snap.is_ok(), "s1 snapshot before eviction must succeed");

        // Open one more session — evicts the LRU (not s1).
        call(OPEN_LINE, &e).expect("session.open over cap");
        assert_eq!(e.session_count(), super::MAX_SESSIONS);

        // s1 must still be accessible.
        let snap_after = call(
            r#"{"method":"session.snapshot","params":{"session":"s1"}}"#,
            &e,
        );
        assert!(
            snap_after.is_ok(),
            "s1 must be retained — it was recently accessed and should not have been evicted"
        );
    }

    // F3-T6: eviction removes the TRUE least-recently-used session, not merely
    // "some" session. Refresh every session except a known victim so the victim
    // alone holds the minimum tick, then prove it is the exact one evicted. (A
    // buggy "evict last-inserted" algorithm would pass F3-T2 but fail this.)
    #[test]
    fn lru_evicts_the_true_least_recently_used() {
        let e = Engine::new();
        let mut ids = Vec::new();
        for _ in 0..super::MAX_SESSIONS {
            let v = call(OPEN_LINE, &e).expect("open");
            ids.push(v["session"].as_str().unwrap().to_string());
        }
        // The 2nd-opened session is the victim; refresh every OTHER session so the
        // victim alone holds the lowest access tick.
        let victim = ids[1].clone();
        for id in &ids {
            if id == &victim {
                continue;
            }
            call(
                &format!(r#"{{"method":"session.snapshot","params":{{"session":"{id}"}}}}"#),
                &e,
            )
            .expect("refresh");
        }
        // Open one more — must evict exactly the victim (the true min-tick entry).
        call(OPEN_LINE, &e).expect("open over cap");
        assert_eq!(e.session_count(), super::MAX_SESSIONS);
        let victim_snap = call(
            &format!(r#"{{"method":"session.snapshot","params":{{"session":"{victim}"}}}}"#),
            &e,
        );
        assert!(
            victim_snap.is_err(),
            "the true least-recently-used session must be the one evicted"
        );
        // A refreshed session (the first-opened) must still be present.
        let survivor = call(
            &format!(
                r#"{{"method":"session.snapshot","params":{{"session":"{}"}}}}"#,
                ids[0]
            ),
            &e,
        );
        assert!(
            survivor.is_ok(),
            "a refreshed session must survive eviction"
        );
    }

    // F3-T3: session count never exceeds the cap across many opens.
    // A tight loop opening 3× MAX_SESSIONS sessions; at no point between opens
    // can the count exceed MAX_SESSIONS.
    #[test]
    fn session_count_never_exceeds_cap() {
        let e = Engine::new();
        for _ in 0..(super::MAX_SESSIONS * 3) {
            call(OPEN_LINE, &e).expect("session.open");
            assert!(
                e.session_count() <= super::MAX_SESSIONS,
                "session_count() exceeded MAX_SESSIONS after an open"
            );
        }
    }

    // F3-T4: closed sessions do not count toward the cap.
    // Open to near-cap, close all, then verify re-opening works without spurious
    // eviction of valid sessions.
    #[test]
    fn closed_sessions_free_capacity() {
        let e = Engine::new();
        let mut ids = Vec::new();
        // Open MAX_SESSIONS sessions.
        for _ in 0..super::MAX_SESSIONS {
            let v = call(OPEN_LINE, &e).expect("open");
            ids.push(v["session"].as_str().unwrap().to_string());
        }
        assert_eq!(e.session_count(), super::MAX_SESSIONS);
        // Close all.
        for id in &ids {
            let v = call(
                &format!(r#"{{"method":"session.close","params":{{"session":"{id}"}}}}"#),
                &e,
            )
            .expect("close");
            assert_eq!(v["closed"], true);
        }
        assert_eq!(e.session_count(), 0);
        // Now we can open MAX_SESSIONS more without evictions.
        for _ in 0..super::MAX_SESSIONS {
            call(OPEN_LINE, &e).expect("re-open after close");
        }
        assert_eq!(e.session_count(), super::MAX_SESSIONS);
    }

    // Single-file patch whose one added line is `line_bytes` long.
    fn patch_with_line(line_bytes: usize) -> Vec<ReviewFile> {
        let patch = format!(
            "--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+{}\n",
            "b".repeat(line_bytes)
        );
        deep_diff_forge_patch::parse(&patch).unwrap()
    }

    #[test]
    fn default_retained_budget_is_128_mib() {
        assert_eq!(MAX_RETAINED_SESSION_BYTES, 128 << 20);
        assert_eq!(Sessions::new().max_retained_bytes, 128 << 20);
    }

    #[test]
    fn default_budget_accepts_multi_mebibyte_session() {
        // Well under 128 MiB, but over any accidentally-additive budget (~1 MiB).
        let mut e = Sessions::new();
        e.open_session(SessionPayload::new(patch_with_line(4 << 20)))
            .expect("a 4 MiB session fits the default budget");
        assert_eq!(e.entries.len(), 1);
    }

    #[test]
    fn estimate_counts_retained_line_text() {
        let files = patch_with_line(10_000);
        assert!(estimated_session_bytes(&files) >= 10_000);
        let mut e = Sessions::new();
        e.max_retained_bytes = 4096;
        let err = e.open_session(SessionPayload::new(files)).unwrap_err();
        assert_eq!(err.code, RESOURCE_EXHAUSTED);
    }

    #[test]
    fn sessions_exactly_filling_the_byte_budget_are_all_retained() {
        let mut e = Sessions::new();
        // Parse each session separately: a clone may shrink vector capacities.
        e.max_retained_bytes = 2 * estimated_session_bytes(&patch_with_line(1));
        let first = e
            .open_session(SessionPayload::new(patch_with_line(1)))
            .unwrap();
        let second = e
            .open_session(SessionPayload::new(patch_with_line(1)))
            .unwrap();
        assert_eq!(e.retained_bytes, e.max_retained_bytes);
        assert!(
            e.snapshot_files(&first).is_some(),
            "at-budget must not evict"
        );
        assert!(e.snapshot_files(&second).is_some());
    }

    #[test]
    fn byte_budget_evicts_as_many_sessions_as_needed() {
        let mut e = Sessions::new();
        let large = patch_with_line(4096);
        let large_bytes = estimated_session_bytes(&large);
        assert!(large_bytes > estimated_session_bytes(&patch_with_line(1)));
        e.open_session(SessionPayload::new(patch_with_line(1)))
            .unwrap();
        e.open_session(SessionPayload::new(patch_with_line(1)))
            .unwrap();
        // Room for the large session only once BOTH small sessions are gone.
        e.max_retained_bytes = large_bytes;
        let kept = e.open_session(SessionPayload::new(large)).unwrap();
        assert_eq!(e.entries.len(), 1);
        assert!(e.snapshot_files(&kept).is_some());
        assert_eq!(e.retained_bytes, large_bytes);
    }

    #[test]
    fn ticks_increase_monotonically() {
        let mut e = Sessions::new();
        assert_eq!(e.next_tick(), 1);
        assert_eq!(e.next_tick(), 2);
        e.open_session(SessionPayload::new(patch_with_line(1)))
            .unwrap();
        assert_eq!(e.next_tick(), 4);
    }

    #[test]
    fn tick_overflow_rebases_densely_and_preserves_lru_order() {
        let mut e = Sessions::new();
        let a = e
            .open_session(SessionPayload::new(patch_with_line(1)))
            .unwrap();
        let b = e
            .open_session(SessionPayload::new(patch_with_line(1)))
            .unwrap();
        let c = e
            .open_session(SessionPayload::new(patch_with_line(1)))
            .unwrap();
        // Recency order: b (oldest), c, a (newest).
        e.entries.get_mut(&b).unwrap().last_tick = u64::MAX - 30;
        e.entries.get_mut(&c).unwrap().last_tick = u64::MAX - 20;
        e.entries.get_mut(&a).unwrap().last_tick = u64::MAX - 10;
        e.tick = u64::MAX;

        assert_eq!(e.next_tick(), 4);
        assert_eq!(e.entries[&b].last_tick, 1);
        assert_eq!(e.entries[&c].last_tick, 2);
        assert_eq!(e.entries[&a].last_tick, 3);
        assert!(e.evict_lru());
        assert!(!e.entries.contains_key(&b), "oldest entry is still the LRU");
    }

    // F3-T5: snapshot on a non-existent session is still SESSION_NOT_FOUND even
    // when the engine is at cap (eviction must not swallow the error).
    #[test]
    fn snapshot_missing_session_at_cap_is_error() {
        let e = Engine::new();
        for _ in 0..super::MAX_SESSIONS {
            call(OPEN_LINE, &e).expect("open");
        }
        let err = call(
            r#"{"method":"session.snapshot","params":{"session":"ghost"}}"#,
            &e,
        )
        .unwrap_err();
        assert_eq!(err.code, SESSION_NOT_FOUND);
    }

    #[test]
    fn every_listed_method_is_dispatched_and_nothing_else_is() {
        // An unlisted name is refused before the dispatcher's arms are consulted.
        let probe = Engine::new();
        for unlisted in ["engine.shutdown", "session.list", "diff.Compute", ""] {
            let request = Request {
                jsonrpc: "2.0".into(),
                id: Value::Null,
                method: unlisted.into(),
                params: Value::Null,
            };
            assert_eq!(
                dispatch(&request, &probe).unwrap_err().code,
                crate::protocol::METHOD_NOT_FOUND,
                "{unlisted}"
            );
        }
        for spec in METHODS {
            let e = Engine::new();
            let line = format!(r#"{{"method":"{}"}}"#, spec.name);
            if let Err(err) = call(&line, &e) {
                assert_ne!(err.code, crate::protocol::METHOD_NOT_FOUND, "{}", spec.name);
            }
            assert!(spec.since <= PROTOCOL_VERSION, "{}", spec.name);
        }
        let names: Vec<&str> = METHODS.iter().map(|m| m.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
        let v = call(r#"{"method":"engine.methods"}"#, &Engine::new()).unwrap();
        assert_eq!(v["methods"].as_array().unwrap().len(), METHODS.len());
        assert_eq!(v["methods"][6]["name"], "diff.compute");
        let v = call(r#"{"method":"engine.initialize"}"#, &Engine::new()).unwrap();
        assert_eq!(v["methods"].as_array().unwrap().len(), METHODS.len());
    }

    /// The daemon reference (`docs/reference/mcp-sdk-daemon.md`, once the README's daemon
    /// section) names every method the daemon implements, in `engine.methods` order, and the
    /// protocol `daemon.health` reports. Before, it omitted `engine.methods` and `diff.compute`
    /// and showed protocol 0.
    #[test]
    fn the_daemon_reference_lists_the_methods_and_protocol() {
        let readme = include_str!("../../../docs/reference/mcp-sdk-daemon.md");
        let start = readme.find("**JSON-RPC methods**").unwrap();
        let paragraph = &readme[start..start + readme[start..].find("\n\n").unwrap()];
        let names: Vec<String> = paragraph
            .split(':')
            .nth(1)
            .unwrap()
            .split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect();
        let methods: Vec<&str> = METHODS.iter().map(|m| m.name).collect();
        assert_eq!(names, methods);
        assert!(readme.contains(&format!("\"protocol\":{PROTOCOL_VERSION},")));
    }

    /// `findings.verify` takes an array, hashes it as compact sorted-key JSONL, and refuses one
    /// whose JSONL is over the limit with `RESOURCE_EXHAUSTED`.
    #[test]
    fn findings_verify_checks_its_input_and_hashes_the_jsonl() {
        use deep_diff_forge_agent::findings::MAX_FINDINGS_BYTES;
        let e = Engine::new();
        let patch = "--- a/x\n+++ b/x\n@@ -1,1 +1,1 @@\n-a\n+b\n";
        let finding =
            json!({"agent": "a", "severity": "low", "title": "t", "body": "b", "path": "x"});
        let request = |findings: Value| {
            let line = json!({"method": "findings.verify", "params": {"patch": patch, "findings": findings}});
            call(&line.to_string(), &e)
        };
        let v = request(json!([finding])).unwrap();
        assert_eq!(
            v["counts"],
            json!({"accepted": 1, "refused": 0, "over_limit": 0})
        );
        let jsonl = format!("{finding}\n");
        assert_eq!(
            v["findings_sha256"],
            deep_diff_forge_core::sha256_hex(jsonl.as_bytes())
        );
        assert_eq!(
            v["input_sha256"],
            deep_diff_forge_core::sha256_hex(patch.as_bytes())
        );
        assert_eq!(
            request(json!("x")).unwrap_err().code,
            crate::protocol::INVALID_PARAMS
        );
        // One object whose line, with its newline, is exactly the limit is read; one byte more is
        // refused.
        let at_limit = |extra: usize| {
            let mut f = finding.clone();
            f["body"] = json!("");
            let base = f.to_string().len() + 1;
            f["body"] = json!("b".repeat(MAX_FINDINGS_BYTES - base + extra));
            request(json!([f]))
        };
        assert!(at_limit(0).is_ok());
        assert_eq!(at_limit(1).unwrap_err().code, RESOURCE_EXHAUSTED);
    }

    /// Protocol 3 adds `diff.diagnostics` (F5a.2): a client that asks for protocol 2 is not told
    /// about it, one that names no protocol or 3 is, and dispatch stays stateless, so a
    /// protocol-2 client that calls it anyway is served.
    #[test]
    fn an_older_client_asking_for_protocol_2_does_not_see_diff_diagnostics() {
        let e = Engine::new();
        let listed = |line: &str| {
            let v = call(line, &e).unwrap();
            let names: Vec<String> = v["methods"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m.as_str().unwrap().to_owned())
                .collect();
            (
                v["protocol"].clone(),
                names.iter().any(|n| n == "diff.diagnostics"),
            )
        };
        assert_eq!(
            listed(r#"{"method":"engine.initialize","params":{"protocol":2}}"#),
            (json!(2), false),
            "a protocol-2 client is told about diff.diagnostics"
        );
        for line in [
            r#"{"method":"engine.initialize"}"#,
            r#"{"method":"engine.initialize","params":{"protocol":3}}"#,
        ] {
            assert_eq!(listed(line), (json!(3), true), "{line}");
        }
        let spec = METHODS
            .iter()
            .find(|m| m.name == "diff.diagnostics")
            .unwrap();
        assert_eq!(spec.since, 3);
        let v = call(r#"{"method":"engine.methods"}"#, &e).unwrap();
        assert_eq!(v["methods"].as_array().unwrap().last().unwrap()["since"], 3);
        let served = call(
            r#"{"method":"engine.initialize","params":{"protocol":2}}"#,
            &e,
        )
        .and_then(|_| {
            call(
                r#"{"method":"diff.diagnostics","params":{"patch":"--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"}}"#,
                &e,
            )
        })
        .unwrap();
        assert_eq!(served["schema"], "deep-diff-forge.diagnostics.v0");
    }

    #[test]
    fn initialize_refuses_a_protocol_it_does_not_speak() {
        let e = Engine::new();
        assert_eq!(
            call(
                r#"{"method":"engine.initialize","params":{"protocol":1}}"#,
                &e
            )
            .unwrap()["protocol"],
            1
        );
        let v0 = call(
            r#"{"method":"engine.initialize","params":{"protocol":0}}"#,
            &e,
        )
        .unwrap();
        assert_eq!(v0["protocol"], 0);
        let names: Vec<&str> = v0["methods"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m.as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"diff.plan")
                && !names.contains(&"diff.compute")
                && !names.contains(&"engine.methods"),
            "{names:?}"
        );
        // Protocol 1 does not list what protocol 2 added; protocol 2 does.
        let v1 = call(
            r#"{"method":"engine.initialize","params":{"protocol":1}}"#,
            &e,
        )
        .unwrap();
        assert!(
            !v1["methods"]
                .as_array()
                .unwrap()
                .contains(&json!("findings.verify"))
        );
        let v2 = call(
            r#"{"method":"engine.initialize","params":{"protocol":2}}"#,
            &e,
        )
        .unwrap();
        assert_eq!(v2["protocol"], 2);
        assert!(
            v2["methods"]
                .as_array()
                .unwrap()
                .contains(&json!("findings.verify"))
        );
        for other in ["4", "\"1\"", "1.5", "null", "-1"] {
            let line =
                format!(r#"{{"method":"engine.initialize","params":{{"protocol":{other}}}}}"#);
            assert_eq!(
                call(&line, &e).unwrap_err().code,
                PROTOCOL_UNSUPPORTED,
                "{other}"
            );
        }
    }

    #[test]
    fn compute_applies_the_input_contracts_and_reports_typed_errors() {
        let e = Engine::new();
        let ok = r#"{"method":"diff.compute","params":{"patch":"--- a/x\n+++ b/x\n@@ -1,1 +1,1 @@\n-a\n+b\n","require_files":true,"require_hunks":true}}"#;
        let v = call(ok, &e).unwrap();
        assert_eq!(v["schema"], "deep-diff-forge.review.v0");
        assert_eq!(v["files"].as_array().unwrap().len(), 1);
        let empty = call(
            r#"{"method":"diff.compute","params":{"patch":"","require_files":true}}"#,
            &e,
        )
        .unwrap_err();
        assert_eq!(
            (empty.code, empty.message.as_str()),
            (
                INPUT_CONTRACT_REFUSED,
                "refused: 0 files in input (--require-files)"
            )
        );
        let header = call(r#"{"method":"diff.compute","params":{"patch":"diff --git a/x b/x\nold mode 100644\nnew mode 100755\n","require_hunks":true}}"#, &e).unwrap_err();
        assert_eq!(
            (header.code, header.message.as_str()),
            (
                INPUT_CONTRACT_REFUSED,
                "refused: 0 hunks in input (--require-hunks)"
            )
        );
        assert!(call(r#"{"method":"diff.compute","params":{"patch":""}}"#, &e).is_ok());
        let bad = call(
            r#"{"method":"diff.compute","params":{"patch":"","require_files":"yes"}}"#,
            &e,
        )
        .unwrap_err();
        assert_eq!(bad.code, crate::protocol::INVALID_PARAMS);
        let garbage = call(
            r#"{"method":"diff.compute","params":{"patch":"--- a/x\n+++ b/x\n+stray\n"}}"#,
            &e,
        )
        .unwrap_err();
        assert_eq!(garbage.code, PATCH_PARSE_FAILED);
        assert_eq!(
            call(r#"{"method":"diff.compute","params":{}}"#, &e)
                .unwrap_err()
                .code,
            crate::protocol::INVALID_PARAMS
        );
    }

    /// One request's answer: its result, or its error's code and message.
    fn answer(engine: &Engine, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        call(&request.to_string(), engine).map_err(|e| (e.code, e.message))
    }

    /// Register KI-282: a param is read as its schema declares it, on every method alike. A whole
    /// number is an integer whatever its JSON form (`4096`, `4096.0`, `4.096e3`); `null` is an
    /// absent optional param (`max_bytes`, `cursor`, `addresses`, `paths`, `require_files`,
    /// `require_hunks`; not `protocol`, whose `null` names no protocol and stays refused); a
    /// whole number outside a budget's range is refused as
    /// outside it, below zero and from 2^64 up included; a fraction or a string keeps the
    /// released words. Before, `4096.0` and `max_bytes: null` were refused while `cursor: null`
    /// was absent, and 2^64 was "must be a non-negative integer".
    #[test]
    fn params_are_read_as_their_schema_says() {
        use crate::protocol::INVALID_PARAMS;
        let e = Engine::new();
        let patch = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
        let with = |member: &str, value: Value| {
            let mut params = json!({"patch": patch});
            params[member] = value;
            params
        };
        for method in ["review.outline", "review.hunks", "diff.diagnostics"] {
            let plain = answer(&e, method, &with("max_bytes", json!(8192))).unwrap();
            for same in [json!(8192.0), json!(8.192e3)] {
                assert_eq!(
                    answer(&e, method, &with("max_bytes", same.clone())),
                    Ok(plain.clone()),
                    "{method} {same}"
                );
            }
            let absent = answer(&e, method, &json!({"patch": patch})).unwrap();
            for member in ["max_bytes", "cursor", "require_files", "require_hunks"] {
                assert_eq!(
                    answer(&e, method, &with(member, Value::Null)),
                    Ok(absent.clone()),
                    "{method} {member}: null"
                );
            }
            let least = if method == "diff.diagnostics" {
                4096
            } else {
                1024
            };
            let outside = |text: &str| {
                Err((
                    INVALID_PARAMS,
                    format!("max_bytes {text} is outside {least}..=16777216"),
                ))
            };
            for (value, text) in [
                (json!(least - 1), (least - 1).to_string()),
                (json!(-1), "-1".to_owned()),
                (json!(-1.0), "-1".to_owned()),
                (json!(16_777_217.0), "16777217".to_owned()),
                (
                    json!(1.844_674_407_370_955_2e19),
                    "18446744073709551616".to_owned(),
                ),
                (json!(u64::MAX), u64::MAX.to_string()),
            ] {
                assert_eq!(
                    answer(&e, method, &with("max_bytes", value.clone())),
                    outside(&text),
                    "{method} {value}"
                );
            }
            for value in [json!(4096.5), json!("4096"), json!(true), json!([4096])] {
                assert_eq!(
                    answer(&e, method, &with("max_bytes", value.clone())),
                    Err((
                        INVALID_PARAMS,
                        "param 'max_bytes' must be a non-negative integer".to_owned()
                    )),
                    "{method} {value}"
                );
            }
        }
        let all = answer(&e, "review.hunks", &json!({"patch": patch})).unwrap();
        for member in ["addresses", "paths"] {
            assert_eq!(
                answer(&e, "review.hunks", &with(member, Value::Null)),
                Ok(all.clone()),
                "{member}: null"
            );
        }
        let protocol = |value: Value| {
            answer(&e, "engine.initialize", &json!({"protocol": value}))
                .map(|r| r["protocol"].clone())
        };
        assert_eq!(protocol(json!(2.0)), Ok(json!(2)));
        assert_eq!(
            protocol(Value::Null),
            Err((
                PROTOCOL_UNSUPPORTED,
                format!(
                    "protocol null is not supported; this daemon speaks 0 to {PROTOCOL_VERSION}"
                )
            ))
        );
        assert_eq!(
            protocol(json!(2.5)),
            Err((
                PROTOCOL_UNSUPPORTED,
                format!(
                    "protocol 2.5 is not supported; this daemon speaks 0 to {PROTOCOL_VERSION}"
                )
            ))
        );
    }

    /// Register KI-283: `review.change`'s `view` is a string; absent or `null` is the outline,
    /// and anything else is refused, never read as the outline (`5` and `[]` were).
    #[test]
    #[expect(clippy::disallowed_methods, reason = "test: makes a Git repository")]
    fn a_view_that_is_not_a_string_is_refused() {
        use crate::protocol::INVALID_PARAMS;
        let scratch = deep_diff_forge_testkit::Scratch::new("change-view");
        let root = std::fs::canonicalize(scratch.path()).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "--no-gpg-sign", "-m", "base"]);
        std::fs::write(root.join("a.rs"), "fn b() {}\n").unwrap();
        let roots = [root.clone()];
        let change = |view: Option<Value>| {
            let mut params = json!({"repo": root.to_str().unwrap(), "selection": "working_tree"});
            if let Some(view) = view {
                params["view"] = view;
            }
            review_change(&params, &roots, Wording::Released).map_err(|e| (e.code, e.message))
        };
        let outline = change(None).unwrap();
        assert_eq!(outline["schema"], "deep-diff-forge.review-outline.v0");
        assert_eq!(change(Some(Value::Null)), Ok(outline.clone()));
        // `include_untracked: null` is the parameter absent (round 2: listed, now held).
        let untracked = json!({"repo": root.to_str().unwrap(), "selection": "working_tree", "include_untracked": null});
        assert_eq!(
            review_change(&untracked, &roots, Wording::Released).map_err(|e| (e.code, e.message)),
            Ok(outline.clone())
        );
        assert_eq!(change(Some(json!("outline"))), Ok(outline));
        for (view, shown) in [(json!(5), "5"), (json!([]), "[]"), (json!(true), "true")] {
            assert_eq!(
                change(Some(view)),
                Err((
                    INVALID_PARAMS,
                    format!("view must be outline, hunks, review or rank, not {shown}")
                ))
            );
        }
    }

    /// Register KI-276: a view page whose one item alone is larger than `max_bytes` (a file entry
    /// with a 1,500-byte path in the outline; a 3,000-byte line, its hunk's only line, in the
    /// hunks) is returned alone, over the budget, and marked `over_budget: true`; at exactly its
    /// size the same page fits and carries no mark. Before, nothing marked such a page.
    #[test]
    fn a_page_over_its_budget_is_marked_and_one_at_it_is_not() {
        let e = Engine::new();
        let long = format!("src/{}.rs", "p".repeat(1500));
        let patch = format!(
            "--- /dev/null\n+++ b/{long}\n@@ -0,0 +1 @@\n+{}\n",
            "x".repeat(3000)
        );
        for method in ["review.outline", "review.hunks"] {
            let at = |max_bytes: usize| {
                answer(&e, method, &json!({"patch": patch, "max_bytes": max_bytes})).unwrap()
            };
            let emitted =
                |page: &Value| deep_diff_forge_core::json_line_safe(&page.to_string()).len();
            let whole = at(crate::views::MAX_MAX_BYTES);
            let size = emitted(&whole);
            assert!(size > crate::views::MIN_MAX_BYTES, "{method}: {size}");
            assert!(whole.get("over_budget").is_none(), "{method}");
            let fits = at(size);
            assert_eq!(
                (emitted(&fits), &fits),
                (size, &whole),
                "{method} at {size}"
            );
            let over = at(size - 1);
            assert_eq!(over["over_budget"], true, "{method} at {}", size - 1);
            assert!(emitted(&over) > size - 1);
            let mut unmarked = over.clone();
            unmarked.as_object_mut().unwrap().remove("over_budget");
            assert_eq!(unmarked, whole, "{method}: the same one item");
            assert!(
                over["next_cursor"].is_null(),
                "{method}: complete for its item"
            );
        }
    }

    /// A repository under a fresh scratch directory, with `files` staged (`stage`) or changed in
    /// the working tree after one commit of empty versions of them.
    #[expect(clippy::disallowed_methods, reason = "test: makes a Git repository")]
    fn repository(
        name: &str,
        files: &[(&str, String)],
        stage: bool,
    ) -> (deep_diff_forge_testkit::Scratch, std::path::PathBuf) {
        let scratch = deep_diff_forge_testkit::Scratch::new(name);
        let root = std::fs::canonicalize(scratch.path()).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        git(&["init", "-q"]);
        git(&[
            "commit",
            "-q",
            "--no-gpg-sign",
            "--allow-empty",
            "-m",
            "base",
        ]);
        for (path, text) in files {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            if !stage {
                std::fs::write(&file, "").unwrap();
                git(&["add", "-A"]);
                git(&["commit", "-q", "--no-gpg-sign", "-m", "empty"]);
            }
            std::fs::write(&file, text).unwrap();
        }
        if stage {
            git(&["add", "-A"]);
        }
        (scratch, root)
    }

    /// Register KI-276, round 2 (VIEWS-A-M1, VIEWS-CL-2): `review.change`'s page keeps room for
    /// the `acquisition` member it carries and is marked on the final answer: `over_budget` if and
    /// only if the answer as written is over `max_bytes`. Astra's repository (one staged file of
    /// 2,600 `a`s: before, an answer one byte over went unmarked), at its own size and one byte
    /// below, both views; and the reviewer's sweep (a file three 120-byte directories deep, 47
    /// budgets from 1,024): none over and unmarked, none marked and within.
    #[test]
    fn a_change_is_marked_on_the_answer_it_returns() {
        let emitted =
            |answer: &Value| deep_diff_forge_core::json_line_safe(&answer.to_string()).len();
        // Astra's file, under a directory whose name puts the outline over the request floor.
        let name = format!("{0}/{0}/test.txt", "d".repeat(200));
        let (_one, root) = repository(
            "change-budget",
            &[(name.as_str(), format!("{}\n", "a".repeat(2600)))],
            true,
        );
        let roots = [root.clone()];
        let change = |view: &str, selection: &str, max_bytes: usize| {
            let params = json!({"repo": root.to_str().unwrap(), "selection": selection, "view": view, "max_bytes": max_bytes});
            review_change(&params, &roots, Wording::Released).unwrap()
        };
        for view in ["outline", "hunks"] {
            let whole = change(view, "staged", crate::views::MAX_MAX_BYTES);
            let size = emitted(&whole);
            assert!(whole.get("over_budget").is_none(), "{view}");
            let at = change(view, "staged", size);
            assert_eq!((emitted(&at), &at), (size, &whole), "{view} at {size}");
            let below = change(view, "staged", size - 1);
            assert_eq!(below["over_budget"], true, "{view} at {}", size - 1);
        }
        let deep = format!("{0}/{0}/{0}/f.rs", "d".repeat(120));
        let (_two, root) = repository(
            "change-sweep",
            &[(deep.as_str(), "fn a() {}\n".to_owned())],
            false,
        );
        let roots = [root.clone()];
        for view in ["outline", "hunks"] {
            for max_bytes in (1024..=1392).step_by(8) {
                let params = json!({"repo": root.to_str().unwrap(), "selection": "working_tree", "view": view, "max_bytes": max_bytes});
                let answer = review_change(&params, &roots, Wording::Released).unwrap();
                let mut bare = answer.clone();
                bare.as_object_mut().unwrap().remove("over_budget");
                assert_eq!(
                    answer.get("over_budget") == Some(&json!(true)),
                    emitted(&bare) > max_bytes,
                    "{view} at {max_bytes}: {} bytes",
                    emitted(&bare)
                );
            }
        }
    }

    /// Round 2 (VIEWS-CL-8) and closing 2 (VIEWS-CL-9): a `view` outside the four names, a
    /// string or not, is refused before Git is run: with a repository no root allows, and with an
    /// allowed repository whose range Git cannot resolve, the `view` refusal comes first; one of
    /// the four names gets the repository's or Git's refusal.
    #[test]
    fn a_view_is_judged_before_the_repository_is_read() {
        use crate::protocol::INVALID_PARAMS;
        // A server with roots, asked for a path none of them holds.
        let (_roots, root) = repository("view-roots", &[], true);
        let some = [root];
        let change = |view: Value| {
            let params = json!({"repo": "no-such-repo", "selection": "staged", "view": view});
            review_change(&params, &some, Wording::Released).map_err(|e| (e.code, e.message))
        };
        assert_eq!(
            change(json!(5)),
            Err((
                INVALID_PARAMS,
                "view must be outline, hunks, review or rank, not 5".to_owned()
            ))
        );
        let refused = change(json!("outline")).unwrap_err();
        assert!(!refused.1.starts_with("view must be"), "{}", refused.1);
        // Closing 2 (VIEWS-CL-9): a string outside the four names too, on a path no root allows
        // and on an allowed repository whose range Git cannot resolve.
        for name in ["bogus", "diagnostics"] {
            assert_eq!(
                change(json!(name)),
                Err((
                    INVALID_PARAMS,
                    format!("view must be outline, hunks, review or rank, not {name}")
                )),
                "{name}"
            );
        }
        let (_repo, root) = repository(
            "view-before-git",
            &[("a.rs", "fn a() {}\n".to_owned())],
            false,
        );
        let roots = [root.clone()];
        let ranged = |view: &str| {
            let params = json!({"repo": root.to_str().unwrap(), "selection": "range", "range": "nosuchref..HEAD", "view": view});
            review_change(&params, &roots, Wording::Released).map_err(|e| (e.code, e.message))
        };
        assert_eq!(
            ranged("bogus"),
            Err((
                INVALID_PARAMS,
                "view must be outline, hunks, review or rank, not bogus".to_owned()
            ))
        );
        let git = ranged("outline").unwrap_err();
        assert!(!git.1.starts_with("view must be"), "{}", git.1);
        // Closing 3: the two refusals that still come before the view's, in their released
        // order: a missing `repo`, then a server started with no `--allow-repo` root.
        let missing = json!({"selection": "staged", "view": "bogus"});
        assert_eq!(
            review_change(&missing, &roots, Wording::Released).map_err(|e| (e.code, e.message)),
            Err((INVALID_PARAMS, "missing string param 'repo'".to_owned()))
        );
        let rootless =
            json!({"repo": root.to_str().unwrap(), "selection": "staged", "view": "bogus"});
        assert_eq!(
            review_change(&rootless, &[], Wording::Released).map_err(|e| (e.code, e.message)),
            Err((
                INVALID_PARAMS,
                "this server reads no repositories; start it with --allow-repo <path>".to_owned()
            ))
        );
    }

    /// Round 2 (VIEWS-CL-5): a whole number written as a float is the integer it names:
    /// `protocol: 0.0` and `-0.0` are served as `protocol: 0` is, with its answer; `max_bytes`
    /// written `1e3`, `2.0` or `0.0` is refused as outside its range; a value past 2^53 written as
    /// a float is the number this server's JSON reader makes of it, which is not exact.
    #[test]
    fn a_whole_number_in_any_form_is_that_number() {
        use crate::protocol::INVALID_PARAMS;
        let e = Engine::new();
        let zero = answer(&e, "engine.initialize", &json!({"protocol": 0})).unwrap();
        for form in [json!(0.0), json!(-0.0)] {
            assert_eq!(
                answer(&e, "engine.initialize", &json!({"protocol": form})),
                Ok(zero.clone()),
                "{form}"
            );
        }
        let patch = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
        for (form, shown) in [
            (json!(1e3), "1000"),
            (json!(2.0), "2"),
            (json!(0.0), "0"),
            (json!(-0.0), "0"),
        ] {
            assert_eq!(
                answer(
                    &e,
                    "review.outline",
                    &json!({"patch": patch, "max_bytes": form})
                ),
                Err((
                    INVALID_PARAMS,
                    format!("max_bytes {shown} is outside 1024..=16777216")
                )),
                "{form}"
            );
        }
        let far = serde_json::from_str::<Value>("9007199254740993.0").unwrap();
        let read = whole_number(&far).unwrap().unwrap();
        // Not the nearest float (…992): the JSON reader's own reading, stated as measured.
        assert_eq!(read, 9_007_199_254_740_994);
    }

    /// Closing 2 (Astra, VIEWS-A-R2-M1): required metadata can exceed the budget even when the
    /// listing is empty. A staged mode-only change in a repository whose whole path is 760 bytes,
    /// view hunks at 1,024 bytes: no hunk, `over_budget: true` (the complete empty page exceeds
    /// the budget), and no next cursor. Closing 3: the path is 760 bytes, so with Git's own paths
    /// under `.git` (under 100 bytes more) it stays well within macOS's 1,024-byte limit (the
    /// fixture made 1,400 bytes before).
    #[test]
    #[expect(clippy::disallowed_methods, reason = "test: makes a Git repository")]
    fn an_empty_listing_over_its_budget_is_marked_with_no_cursor() {
        use std::os::unix::fs::PermissionsExt as _;
        const WHOLE: usize = 760;
        let scratch = deep_diff_forge_testkit::Scratch::new("change-empty-over");
        let mut root = std::fs::canonicalize(scratch.path()).unwrap();
        assert!(root.as_os_str().len() < 500, "{}", root.display());
        while root.as_os_str().len() < WHOLE {
            // The bytes of the next name after its `/`; a long stretch leaves at least two bytes,
            // so the last name is never empty.
            let left = WHOLE - root.as_os_str().len() - 1;
            let name = if left > 200 { 200.min(left - 2) } else { left };
            root.push("d".repeat(name));
        }
        assert_eq!(root.as_os_str().len(), WHOLE, "{}", root.display());
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        git(&["init", "-q"]);
        let file = root.join("run.sh");
        std::fs::write(&file, "echo\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "--no-gpg-sign", "-m", "base"]);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        git(&["add", "-A"]);
        let roots = [root.clone()];
        let params = json!({"repo": root.to_str().unwrap(), "selection": "staged", "view": "hunks", "max_bytes": 1024});
        let answer = review_change(&params, &roots, Wording::Released).unwrap();
        assert_eq!(answer["hunks"], json!([]), "{answer}");
        assert_eq!(answer["selected_hunks"], 0);
        assert_eq!(answer["over_budget"], true);
        assert!(answer["next_cursor"].is_null());
    }

    /// The four descriptor refusals as `review.change` answers them (lane PDOOR; Vesper's answer
    /// 11, section 2, and answer 12, section 4): each member runs alone in its own re-run, with a
    /// stand-in `git` first on `PATH` that notes every start and then runs the real Git. At start
    /// number `after` it waits until this process holds what the next reading refuses, so the
    /// readings are the real ones, at a chosen Git start, and the note shows that the refused Git
    /// was never started.
    #[cfg(target_os = "linux")]
    mod descriptor_refusals {
        use super::*;
        use deep_diff_forge_testkit::{Scratch, rerun};
        use std::ffi::OsString;
        use std::path::{Path, PathBuf};
        use std::time::Duration;

        // Her four messages, written out here: the product's constants are held against them.
        const W5: &str = "git admission: this process holds an inheritable descriptor outside standard input, output and error; the requested Git process was not started";
        const W6: &str = "git admission: inherited descriptors could not be checked completely; the requested Git process was not started";
        const D5A: &str = "patch: this process holds an inheritable descriptor outside standard input, output and error; the requested Git process was not started";
        const D5B: &str = "patch: inherited descriptors could not be checked completely; the requested Git process was not started";

        /// What stands in the way of the next Git start.
        #[derive(Clone, Copy)]
        enum Held {
            /// One socket open across `exec`: the reading finds it.
            Inheritable,
            /// More close-on-exec descriptors than a reading's entry bound: it does not complete.
            TooMany,
            /// The stand-in, open for writing: its start fails, as "Text file busy" (a missing
            /// program would not do: the search of `PATH` goes on to the real Git).
            Busy,
        }
        /// What is held, until it is dropped.
        type Kept = (Option<std::os::fd::OwnedFd>, Vec<std::fs::File>);

        impl Held {
            fn hold(self, bin: &Path) -> Kept {
                match self {
                    Self::Inheritable => {
                        let socket = rustix::net::socket_with(
                            rustix::net::AddressFamily::UNIX,
                            rustix::net::SocketType::STREAM,
                            rustix::net::SocketFlags::empty(),
                            None,
                        );
                        (Some(socket.unwrap()), Vec::new())
                    }
                    Self::TooMany => {
                        use rustix::process::{Resource, getrlimit, setrlimit};
                        let most = deep_diff_forge_core::descriptors::BOUNDS.entries + 1;
                        let mut limit = getrlimit(Resource::Nofile);
                        limit.current = limit.maximum;
                        setrlimit(Resource::Nofile, limit).unwrap();
                        let null = || std::fs::File::open("/dev/null").expect("a descriptor");
                        (None, std::iter::repeat_with(null).take(most).collect())
                    }
                    Self::Busy => {
                        let mut open = std::fs::OpenOptions::new();
                        let git = open.append(true).open(bin.join("git"));
                        (None, vec![git.unwrap()])
                    }
                }
            }
        }

        fn script(at: &Path, text: &str) {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::write(at, text).unwrap();
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// The stand-in, for the real Git `git`.
        fn stand_in(bin: &Path, git: &Path, after: usize) {
            let text = format!(
                "#!/bin/sh\nd='{}'\necho \"$*\" >>\"$d/starts\"\nn=0\nwhile read -r _; do n=$((n+1)); done <\"$d/starts\"\nif [ $n -eq {after} ]; then\n: >\"$d/reached\"\ni=0\nwhile [ ! -e \"$d/held\" ] && [ $i -lt 2000 ]; do sleep 0.01; i=$((i+1)); done\nfi\nexec '{}' \"$@\"\n",
                bin.display(),
                git.display()
            );
            script(&bin.join("git"), &text);
        }

        fn wait_for(file: &Path) {
            for _ in 0..2000 {
                if file.exists() {
                    return;
                }
                std::thread::park_timeout(Duration::from_millis(10));
            }
            panic!("{} never came", file.display());
        }

        fn search_path() -> OsString {
            #[expect(
                clippy::disallowed_methods,
                reason = "test: where the stand-in goes first"
            )]
            std::env::var_os("PATH").expect("PATH")
        }

        /// `true` in the re-run of `test`; otherwise re-run it, with a directory for the stand-in
        /// first on `PATH`, and `false`: the caller returns.
        fn in_rerun(test: &str) -> bool {
            #[expect(clippy::disallowed_methods, reason = "test: reads the re-run's marker")]
            if std::env::var_os(rerun::MARKER).is_some() {
                rerun::started_clean();
                return true;
            }
            let name = rerun::test_name(test);
            let bin = Scratch::new("descriptor-refusals");
            let mut path = OsString::from(bin.path());
            path.push(":");
            path.push(search_path());
            let env = [(OsString::from("PATH"), path)];
            let (code, stdout, stderr) = rerun::rerun_with(name, &env, None);
            assert!(
                code == Some(0) && stdout.contains("test result: ok. 1 passed;"),
                "the re-run of {name} failed or did not run ({code:?}):\n{stdout}\n{stderr}"
            );
            false
        }

        /// A repository, the request for it, and the directory of the stand-in, which is first on
        /// `PATH` and has no `git` yet: the repository is made with the real Git.
        struct Case {
            _scratch: Scratch,
            root: PathBuf,
            params: Value,
            bin: PathBuf,
            git: PathBuf,
        }

        impl Case {
            /// `staged` changes of the index, `untracked` files of the working tree beside them:
            /// with any, the request reads the working tree with its untracked files.
            fn new(staged: &[(&str, &str)], untracked: &[(&str, &str)]) -> Self {
                let staged: Vec<_> = staged
                    .iter()
                    .map(|(at, text)| (*at, (*text).to_owned()))
                    .collect();
                let (scratch, root) = repository("refusals", &staged, true);
                for (at, text) in untracked {
                    let file = root.join(at);
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, text).unwrap();
                }
                let dirs: Vec<PathBuf> = std::env::split_paths(&search_path()).collect();
                let mut gits = dirs[1..].iter().map(|dir| dir.join("git"));
                let git = gits.find(|git| git.is_file()).expect("the real Git");
                let whole = !untracked.is_empty();
                let selection = if whole { "working_tree" } else { "staged" };
                let params = json!({"repo": root.to_str().unwrap(), "selection": selection,
                    "include_untracked": whole});
                Self {
                    _scratch: scratch,
                    root,
                    params,
                    bin: dirs[0].clone(),
                    git,
                }
            }

            /// The answer of the request whose Git start after the first `after` ones meets
            /// `held` (none held: `None`), and the starts noted.
            fn answer(
                &self,
                after: usize,
                held: Option<Held>,
            ) -> (Result<Value, RpcError>, Vec<String>) {
                let bin = &self.bin;
                deep_diff_forge_core::git_admission::begin_request();
                for old in ["starts", "reached", "held"] {
                    let _ = std::fs::remove_file(bin.join(old));
                }
                stand_in(bin, &self.git, if held.is_some() { after } else { 0 });
                let review = || {
                    review_change(
                        &self.params,
                        std::slice::from_ref(&self.root),
                        Wording::Released,
                    )
                };
                let answer = match held {
                    None => review(),
                    Some(held) => std::thread::scope(|threads| {
                        let holder = threads.spawn(move || {
                            if after > 0 {
                                wait_for(&bin.join("reached"));
                            }
                            let kept = held.hold(bin);
                            std::fs::write(bin.join("held"), "").unwrap();
                            kept
                        });
                        if after == 0 {
                            wait_for(&bin.join("held"));
                        }
                        let answer = review();
                        drop(holder.join().unwrap());
                        answer
                    }),
                };
                // A Git started and then left would still be this process's child, and its note
                // could come later: none is left before the notes are read.
                while rustix::process::wait(rustix::process::WaitOptions::empty()).is_ok() {}
                let starts = std::fs::read_to_string(bin.join("starts")).unwrap_or_default();
                (answer, starts.lines().map(str::to_owned).collect())
            }
        }

        /// In a re-run: the refusal of a staged `review.change` whose Git start after the first
        /// `after` ones meets `held`, and the starts noted.
        fn refused_after(after: usize, held: Held) -> (RpcError, Vec<String>) {
            let case = Case::new(&[("f.rs", "fn a() {}\n")], &[]);
            let (answer, starts) = case.answer(after, Some(held));
            let refusal = answer.expect_err("the refused start got an answer");
            (refusal, starts)
        }

        /// The answer is `words`, and the last of the `after` Git starts noted is `last`: the
        /// refused Git was not started.
        fn answers(test: &str, after: usize, last: &str, held: Held, words: &str) {
            if !in_rerun(test) {
                return;
            }
            let (refusal, starts) = refused_after(after, held);
            assert_eq!(
                refusal.message, words,
                "the fixed message, after {starts:?}"
            );
            assert_eq!(refusal.code, crate::protocol::GIT_FAILED);
            assert_eq!(
                starts.len(),
                after,
                "the refused Git was started: {starts:?}"
            );
            assert!(
                starts
                    .last()
                    .is_none_or(|start| start.split_whitespace().any(|word| word == last)),
                "the start before it was not {last}: {starts:?}"
            );
        }

        macro_rules! refusal {
            ($($test:ident: $after:literal, $last:literal, $held:ident, $words:expr;)*) => {$(
                #[test]
                fn $test() {
                    let test = concat!(module_path!(), "::", stringify!($test));
                    answers(test, $after, $last, Held::$held, $words);
                }
            )*};
        }
        // Discovery: the admission reads before `git version`, and the patch crate before
        // `git rev-parse`. Later: the patch crate before the listing of the configuration, and the
        // admission before the command after it.
        refusal! {
            discovery_answers_w5_found_by_the_admission: 0, "", Inheritable, W5;
            discovery_answers_w6_unchecked_by_the_admission: 0, "", TooMany, W6;
            discovery_answers_d5a_found_by_the_patch_crate: 1, "version", Inheritable, D5A;
            discovery_answers_d5b_unchecked_by_the_patch_crate: 1, "version", TooMany, D5B;
            acquisition_answers_w5_found_by_the_admission: 3, "config", Inheritable, W5;
            acquisition_answers_w6_unchecked_by_the_admission: 3, "config", TooMany, W6;
            acquisition_answers_d5a_found_by_the_patch_crate: 2, "rev-parse", Inheritable, D5A;
            acquisition_answers_d5b_unchecked_by_the_patch_crate: 2, "rev-parse", TooMany, D5B;
        }

        /// The change a member of ruling 12's row R8 asks for.
        #[derive(Clone, Copy)]
        enum Change {
            /// Staged, with the binary file `b.bin`: Git reads it again as text.
            Binary,
            /// The working tree, with `b.bin` untracked.
            UntrackedBinary,
            /// The working tree, with an untracked directory the server looks into.
            Directory,
        }

        /// Row R8 of ruling 12 (Vesper's answer 13): the request answers in full with nothing held
        /// (a binary file with its hunk, hazard and score, so a shorter answer is no pass); with
        /// `held` before the start `past` starts after the first whose arguments contain `named`,
        /// it answers `words`, nothing else, and that Git and every later one is not started.
        fn absorbs_nothing(
            test: &str,
            change: Change,
            (named, past): (&str, usize),
            held: Held,
            words: &str,
        ) {
            if !in_rerun(test) {
                return;
            }
            let (source, binary) = (("f.rs", "fn a() {}\n"), ("b.bin", "a\0b\n"));
            let below = ("d/e/x.rs", "x\n");
            let case = match change {
                Change::Binary => Case::new(&[source, binary], &[]),
                // (with a directory in both: the look at the directories asks `git check-ignore`
                // about it and waits, so that Git's note comes before the next one's)
                Change::UntrackedBinary => Case::new(&[source], &[binary, below]),
                Change::Directory => Case::new(&[source], &[below]),
            };
            let (whole, clean) = case.answer(0, None);
            let whole = whole.unwrap_or_else(|e| panic!("(control) no answer: {}", e.message));
            if !matches!(change, Change::Directory) {
                let files = whole["files"].as_array().unwrap();
                let file = files.iter().find(|file| file["path"] == "b.bin").unwrap();
                assert_eq!(
                    (
                        &file["hunk_count"],
                        &file["hunks"][0]["hazards"],
                        &file["score"]
                    ),
                    (&json!(1), &json!(["control"]), &json!(12)),
                    "(control) the whole answer for b.bin: {file}"
                );
            }
            let first = clean.iter().position(|start| start.contains(named));
            let target = first.unwrap_or_else(|| panic!("no {named}: {clean:#?}")) + past;
            assert!(target < clean.len(), "(control) no start there: {clean:#?}");
            let (answer, starts) = case.answer(target, Some(held));
            match answer {
                Ok(short) => panic!("ANSWERED after a refused Git start: {}", short["files"]),
                Err(refusal) => {
                    assert_eq!(refusal.message, words, "NOT THE FIXED MESSAGE");
                    assert_eq!(refusal.code, crate::protocol::GIT_FAILED);
                }
            }
            assert_eq!(
                starts,
                clean[..target],
                "the Git starts before the refused one"
            );
        }

        macro_rules! absorbs_nothing {
            ($($test:ident: $change:ident, $named:literal + $past:literal, $held:ident, $words:expr;)*) => {$(
                #[test]
                fn $test() {
                    let test = concat!(module_path!(), "::", stringify!($test));
                    absorbs_nothing(test, Change::$change, ($named, $past), Held::$held, $words);
                }
            )*};
        }
        absorbs_nothing! {
            the_attribute_query_answers_w5: Binary, " check-attr " + 0, Inheritable, W5;
            the_attribute_query_answers_w6: Binary, " check-attr " + 0, TooMany, W6;
            the_listing_before_the_second_reading_answers_w5: Binary, " check-attr " + 1, Inheritable, W5;
            the_second_reading_answers_d5a: Binary, " --text " + 0, Inheritable, D5A;
            the_second_reading_answers_d5b: Binary, " --text " + 0, TooMany, D5B;
            the_last_listing_answers_d5a: Binary, " --text " + 1, Inheritable, D5A;
            the_last_listing_answers_d5b: Binary, " --text " + 1, TooMany, D5B;
            the_listing_after_the_patch_answers_d5a: Binary, " --patch " + 1, Inheritable, D5A;
            the_untracked_second_reading_answers_w5: UntrackedBinary, " --text --no-index " + 0, Inheritable, W5;
            the_untracked_second_reading_answers_w6: UntrackedBinary, " --text --no-index " + 0, TooMany, W6;
            the_look_at_directories_answers_w5: Directory, " check-ignore " + 0, Inheritable, W5;
            the_look_at_directories_answers_w6: Directory, " check-ignore " + 0, TooMany, W6;
        }

        /// A start that fails for another reason, at the same two points: the general sentences,
        /// and nothing of what the system said.
        #[test]
        fn discovery_repeats_nothing_of_an_ordinary_start_error() {
            let test = concat!(
                module_path!(),
                "::discovery_repeats_nothing_of_an_ordinary_start_error"
            );
            if !in_rerun(test) {
                return;
            }
            let (refusal, starts) = refused_after(0, Held::Busy);
            assert!(
                refusal.message.starts_with("repo ")
                    && refusal.message.contains(": Git could not name the repository's directories (not a Git repository, or Git refused or failed); "),
                "the general discovery sentence: {}",
                refusal.message
            );
            unsaid(&refusal.message);
            assert!(starts.is_empty(), "{starts:?}");
        }

        #[test]
        fn acquisition_repeats_nothing_of_an_ordinary_start_error() {
            let test = concat!(
                module_path!(),
                "::acquisition_repeats_nothing_of_an_ordinary_start_error"
            );
            let words =
                "could not run `git config` (the system's words are not repeated to a client)";
            answers(test, 2, "rev-parse", Held::Busy, words);
            unsaid(words);
        }

        fn unsaid(message: &str) {
            for system in ["os error", "busy", "descriptor"] {
                assert!(
                    !message.contains(system),
                    "{system:?} is repeated: {message}"
                );
            }
        }

        /// Only a whole known message is recognised, and only as a failed start.
        #[test]
        fn a_detail_that_is_not_the_whole_message_is_not_repeated() {
            for fixed in [W5, W6, D5A, D5B] {
                let start = |detail: String| {
                    let command = "git diff";
                    let error = deep_diff_forge_patch::GitAcquireError::Spawn {
                        command,
                        stage: deep_diff_forge_patch::SpawnStage::NotStarted,
                        detail,
                    };
                    acquire_error(error, Wording::Released).message
                };
                assert_eq!(start(fixed.to_owned()), fixed);
                for near in [
                    format!("{fixed}: 22"),
                    format!("could not run: {fixed}"),
                    format!("{fixed}\n"),
                    fixed.to_uppercase(),
                    fixed[1..].to_owned(),
                ] {
                    assert_eq!(
                        start(near.clone()),
                        "could not run `git diff` (the system's words are not repeated to a client)",
                        "a near message was recognised: {near:?}"
                    );
                }
            }
        }
    }
}

/// Lane SPAWNF (Vesper's answer 22): the errors of a `git version` that ran and failed before a
/// second reading (what the patch crate's
/// `a_version_check_that_ran_and_failed_before_a_second_reading_is_returned_and_no_answer` gets)
/// follow the path of every Git failure: error 3, the general sentence, and nothing of the detail.
/// `rpc`, the daemon and MCP answer with this error.
#[cfg(test)]
mod version_check_mapper_tests {
    use super::{Wording, acquire_error};
    use deep_diff_forge_patch::{GitAcquireError, SpawnStage};

    #[test]
    fn a_failed_version_check_before_a_second_reading_is_answered_as_a_git_failure() {
        for command in ["git diff --text", "git diff --no-index --text"] {
            for detail in [
                "`git version` ended with exit status: 1",
                "`git version` wrote more than its output limit",
                "`git version` was started, but its result could not be read: x",
            ] {
                let error = GitAcquireError::Spawn {
                    command,
                    stage: SpawnStage::VersionCheck,
                    detail: detail.to_owned(),
                };
                let answered = acquire_error(error, Wording::WithoutInput);
                assert_eq!(answered.code, crate::protocol::GIT_FAILED);
                assert_eq!(
                    answered.message,
                    format!(
                        "could not run `{command}` (the system's words are not repeated to a client)"
                    )
                );
            }
        }
    }
}

/// Package NOANS of 0.11.2 (KI-489): a reading that ended with no answer is a Git failure to a
/// client, by a fixed sentence that names the command and nothing else.
#[cfg(test)]
mod no_answer_mapper_tests {
    use super::{Wording, acquire_error};
    use deep_diff_forge_patch::GitAcquireError;

    #[test]
    fn a_reading_with_no_answer_is_answered_as_a_git_failure() {
        for wording in [Wording::Released, Wording::WithoutInput] {
            for error in [
                GitAcquireError::NoAnswer {
                    command: "git x",
                    detail: "the detail",
                },
                GitAcquireError::ResponseTooLarge {
                    reading: "git x",
                    limit_bytes: 1,
                },
            ] {
                let answered = acquire_error(error, wording);
                assert_eq!(answered.code, crate::protocol::GIT_FAILED);
                assert_eq!(answered.message, "`git x` gave no answer DDF can use");
            }
        }
    }
}
