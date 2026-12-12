//! Hardened pure-Rust `AF_UNIX` (`0o600`, `SO_PEERCRED`) MCP transport (`II-MH-04`).
//!
//! Binds owner-private Unix domain sockets via `deep_diff_forge_daemon::{bind_explicit, bind_secure}`,
//! verifies kernel peer credentials (`SO_PEERCRED` / `getpeereid`) on every accepted stream,
//! enforces bounded I/O timeouts (`PEER_IO_TIMEOUT`), fail-closed concurrency saturation
//! (`MAX_MCP_UDS_PEERS` = `32`, JSON-RPC error code `8`), listener-wide aggregate raw-byte and
//! in-flight work budgets (`ListenerByteBudget`, `MAX_MCP_UDS_AGGREGATE_BYTES` = `128 MiB`,
//! `MAX_MCP_UDS_INFLIGHT_WORK` = `8`), reaps finished worker `JoinHandle`s on every accept, shares
//! a single listener-scoped `SharedVaultLedger` across reconnects, and loads owner-private
//! (`0o600`/`0o400`, non-symlink, `O_NOFOLLOW`, bounded `Read::take(257)`, zeroized, non-zero)
//! non-`Copy` `VaultKey` material.

#![forbid(unsafe_code)]

use std::io::{Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use deep_diff_forge_core::mcp_security::VaultKey;
use deep_diff_forge_daemon::{
    BoundListener, bind_explicit, bind_secure, current_euid, default_mcp_socket_path, peer_euid,
    require_peer_user,
};

/// JSON-RPC saturation error code returned when all `max_active_peers` slots, listener aggregate
/// byte budget, or concurrent in-flight work permits are exhausted.
pub(crate) const PEER_SATURATED_CODE: i64 = 8;

/// Maximum concurrent active MCP `AF_UNIX` peer connections admitted at once.
pub(crate) const MAX_MCP_UDS_PEERS: usize = 32;

/// Maximum aggregate raw inbound request bytes buffered simultaneously across all `AF_UNIX` peers
/// (`128 MiB`, eliminating the `32 * 65 MiB` multi-peer exhaustion window).
pub(crate) const MAX_MCP_UDS_AGGREGATE_BYTES: usize = 128 * 1024 * 1024;

/// Maximum concurrent in-flight MCP requests executing simultaneously across all `AF_UNIX` peers.
pub(crate) const MAX_MCP_UDS_INFLIGHT_WORK: usize = 8;

/// Bounded read and write socket timeout applied to every accepted MCP `AF_UNIX` stream.
pub(crate) const PEER_IO_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum size in bytes of a vault key file on disk or stream.
const MAX_VAULT_KEY_FILE_BYTES: u64 = 256;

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

/// RAII slot guard decrementing active peer count even if a worker thread unwinds.
struct PeerSlotGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for PeerSlotGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Try to reserve a peer slot up to `limit` without exceeding it.
fn try_acquire_peer_slot(active: &Arc<AtomicUsize>, limit: usize) -> Option<PeerSlotGuard> {
    let mut cur = active.load(Ordering::Acquire);
    while cur < limit {
        match active.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                return Some(PeerSlotGuard {
                    active: Arc::clone(active),
                });
            }
            Err(next) => cur = next,
        }
    }
    None
}

/// Reap all completed worker thread handles so long-running listeners never leak `JoinHandle`s.
pub(crate) fn reap_finished_handles(handles: &mut Vec<std::thread::JoinHandle<()>>) {
    handles.retain(|h| !h.is_finished());
}

/// Read an owner-private (`mode & 0o077 == 0`), non-symlink regular vault key file containing
/// either 32 raw bytes or 64 trimmed ASCII hex characters (refusing all-zero keys) into a
/// non-`Copy`, zeroizing [`VaultKey`].
pub(crate) fn load_vault_key_file(path: &Path) -> std::io::Result<VaultKey> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "vault key path must not be a symlink",
        ));
    }
    if !link_meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "vault key path must be a regular file",
        ));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true)
        .custom_flags((nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK).bits());
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "vault key target is not a regular file",
        ));
    }
    if meta.uid() != current_euid() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "vault key file must be owned by the current user",
        ));
    }
    if (meta.mode() & 0o077) != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "vault key file must be owner-private (mode 0600 or 0400)",
        ));
    }
    if meta.len() > MAX_VAULT_KEY_FILE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "vault key file metadata exceeds 256-byte cap",
        ));
    }
    let mut bytes = Vec::with_capacity(257);
    if let Err(err) = std::io::Read::take(&file, 257).read_to_end(&mut bytes) {
        bytes.fill(0);
        std::hint::black_box(&bytes);
        return Err(err);
    }
    parse_and_zeroize_vault_key_buf(&mut bytes)
}

/// Validate the bounded byte buffer, parse the 32-byte [`VaultKey`], and unconditionally zeroize
/// `bytes`.
fn parse_and_zeroize_vault_key_buf(bytes: &mut [u8]) -> std::io::Result<VaultKey> {
    let result = if bytes.len() > 256 {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "vault key stream exceeds 256-byte cap",
        ))
    } else {
        parse_vault_key_bytes(bytes)
    };
    bytes.fill(0);
    std::hint::black_box(bytes);
    result
}

/// Parse 32 raw key bytes or 64 trimmed ASCII hex chars into a non-`Copy`, zeroizing [`VaultKey`],
/// refusing all-zero keys and zeroing any temporary stack buffer before returning.
pub(crate) fn parse_vault_key_bytes(raw: &[u8]) -> std::io::Result<VaultKey> {
    let mut buf = [0u8; 32];
    if raw.len() == 32 {
        buf.copy_from_slice(raw);
    } else {
        let trimmed = std::str::from_utf8(raw)
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "vault key must be 32 raw bytes or 64 hex chars",
                )
            })?
            .trim();
        if trimmed.len() != 64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "vault key hex must be exactly 64 ASCII hex characters",
            ));
        }
        for (&[hi_ch, lo_ch], slot) in trimmed
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .zip(buf.iter_mut())
        {
            let (Ok(hi), Ok(lo)) = (hex_nibble(hi_ch), hex_nibble(lo_ch)) else {
                buf.fill(0);
                std::hint::black_box(&buf);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid hex character in vault key",
                ));
            };
            *slot = (hi << 4) + lo;
        }
    }
    VaultKey::from_owned_mut(&mut buf).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "vault key must not be all zeros",
        )
    })
}

fn hex_nibble(b: u8) -> std::io::Result<u8> {
    char::from(b)
        .to_digit(16)
        .map(|d| d.to_le_bytes()[0])
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid hex character in vault key",
            )
        })
}

/// Verify kernel `SO_PEERCRED` / `getpeereid` credentials on `stream` against `expected_uid`
/// and return the authenticated peer effective UID.
pub(crate) fn authenticate_peer(stream: &UnixStream, expected_uid: u32) -> std::io::Result<u32> {
    require_peer_user(stream, expected_uid)?;
    peer_euid(stream)
}

/// Configure blocking mode and bounded read/write timeouts (`PEER_IO_TIMEOUT`) on `stream`.
pub(crate) fn configure_peer_timeouts(stream: &UnixStream) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(PEER_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(PEER_IO_TIMEOUT))
}

/// Write a single JSON-RPC saturation error line and close the excess peer cleanly.
fn reject_saturated_peer(mut stream: UnixStream) {
    let line = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{{\"code\":{PEER_SATURATED_CODE},\"message\":\"saturated: active peer limit reached\"}}}}\n"
    );
    if stream.write_all(line.as_bytes()).is_ok() {
        drop(stream.flush());
    }
}

/// Resolve and bind the requested MCP Unix domain socket (`"default"` uses
/// `$XDG_RUNTIME_DIR/deep-diff-forge/deep-diff-forge-mcp.sock`; any explicit path uses
/// fail-closed `bind_explicit`).
pub(crate) fn bind_mcp_socket(socket_arg: &str) -> std::io::Result<(PathBuf, BoundListener)> {
    if socket_arg == "default" {
        let path = default_mcp_socket_path().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "XDG_RUNTIME_DIR is unavailable for default MCP Unix socket",
            )
        })?;
        let bound = bind_secure(&path)?;
        Ok((path, bound))
    } else {
        let path = PathBuf::from(socket_arg);
        let bound = bind_explicit(&path)?;
        Ok((path, bound))
    }
}

/// Bind `socket_arg` (`0o600`) and serve MCP sessions over `AF_UNIX` with `SO_PEERCRED` peer UID
/// verification, bounded `PEER_IO_TIMEOUT`, `MAX_MCP_UDS_PEERS` saturation enforcement,
/// listener-wide aggregate byte & in-flight work budgets (`H-03`), and listener-scoped vault
/// anti-replay/circuit-breaker ledger (`M-01`).
pub(crate) fn serve_unix_socket(
    socket_arg: &str,
    allowed_repos: Vec<PathBuf>,
    vault_key: Option<Arc<VaultKey>>,
) -> std::io::Result<()> {
    let (_path, bound) = bind_mcp_socket(socket_arg)?;
    let stop = Arc::new(AtomicBool::new(false));
    let budget = ListenerByteBudget::new(MAX_MCP_UDS_AGGREGATE_BYTES, MAX_MCP_UDS_INFLIGHT_WORK);
    let vault_ledger = vault_key.map(crate::mcp::SharedVaultLedger::new);
    serve_bound_listener(
        &bound,
        MAX_MCP_UDS_PEERS,
        &stop,
        None,
        Arc::new(move |stream: UnixStream, peer_uid: u32| {
            let _ = crate::mcp::serve_unix_stream(
                &stream,
                peer_uid,
                allowed_repos.clone(),
                vault_ledger.clone(),
                Some(Arc::clone(&budget)),
            );
        }),
    )
}

/// Accept connections on `bound` until `stop` is signalled or `max_connections` (when `Some`)
/// have been accepted. Verifies kernel `SO_PEERCRED` peer UID, configures `PEER_IO_TIMEOUT`,
/// reaps finished `JoinHandle`s on every accept, enforces `max_active_peers` saturation with
/// JSON-RPC code `8`, and invokes `on_peer(stream, peer_uid)` for each admitted peer.
pub(crate) fn serve_bound_listener<F>(
    bound: &BoundListener,
    max_active_peers: usize,
    stop: &Arc<AtomicBool>,
    max_connections: Option<usize>,
    on_peer: Arc<F>,
) -> std::io::Result<()>
where
    F: Fn(UnixStream, u32) + Send + Sync + 'static,
{
    let active = Arc::new(AtomicUsize::new(0));
    serve_counted(
        bound,
        max_active_peers,
        stop,
        max_connections,
        on_peer,
        &active,
    )
}

fn serve_counted<F>(
    bound: &BoundListener,
    max_active_peers: usize,
    stop: &AtomicBool,
    max_connections: Option<usize>,
    on_peer: Arc<F>,
    active: &Arc<AtomicUsize>,
) -> std::io::Result<()>
where
    F: Fn(UnixStream, u32) + Send + Sync + 'static,
{
    let expected_uid = current_euid();
    let mut accepted = 0usize;
    let mut handles = Vec::new();
    for incoming in bound.listener().incoming() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let stream = match incoming {
            Ok(stream) => stream,
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue;
            }
            Err(err) => return Err(err),
        };
        reap_finished_handles(&mut handles);
        let Ok(peer_uid) = authenticate_peer(&stream, expected_uid) else {
            continue;
        };
        if configure_peer_timeouts(&stream).is_err() {
            continue;
        }
        accepted += 1;
        if let Some(slot) = try_acquire_peer_slot(active, max_active_peers) {
            let callback = Arc::clone(&on_peer);
            let handle = std::thread::spawn(move || {
                let _guard = slot;
                callback(stream, peer_uid);
            });
            handles.push(handle);
        } else {
            reject_saturated_peer(stream);
        }
        if max_connections == Some(accepted) {
            break;
        }
    }
    for handle in handles {
        drop(handle.join());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use deep_diff_forge_core::mcp_security::{
        MCP_CAPABILITY_LOCKED, OPAQUE_MCP_REFUSAL_MSG, VaultCapabilityToken,
    };
    use deep_diff_forge_core::sha256;
    use std::io::{BufRead as _, BufReader};
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Barrier;

    fn wait_server_exit(
        rx: &std::sync::mpsc::Receiver<std::io::Result<()>>,
        stop: &Arc<AtomicBool>,
        sock_path: &Path,
    ) -> std::io::Result<()> {
        if let Ok(res) = rx.recv_timeout(Duration::from_secs(2)) {
            return res;
        }
        stop.store(true, Ordering::Release);
        let _ = UnixStream::connect(sock_path);
        Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "serve_bound_listener did not exit within 2s deadline",
        ))
    }

    #[test]
    fn vault_key_file_rejects_permissive_symlink_oversized_bad_hex_and_all_zero() {
        assert_eq!(MAX_MCP_UDS_PEERS, 32);
        assert_eq!(MAX_MCP_UDS_AGGREGATE_BYTES, 128 * 1024 * 1024);
        assert_eq!(MAX_MCP_UDS_INFLIGHT_WORK, 8);
        assert_eq!(PEER_SATURATED_CODE, 8);
        assert_eq!(PEER_IO_TIMEOUT, Duration::from_secs(30));

        let scratch = deep_diff_forge_testkit::Scratch::new("mcp-uds-keys");

        // 1. World-readable (0644) -> fail closed
        let world = scratch.path().join("world.key");
        std::fs::write(&world, "a".repeat(64)).expect("write world key");
        std::fs::set_permissions(&world, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 644");
        let err = load_vault_key_file(&world).expect_err("0644 key must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        // 2. Group-readable (0640) -> fail closed
        let group = scratch.path().join("group.key");
        std::fs::write(&group, "b".repeat(64)).expect("write group key");
        std::fs::set_permissions(&group, std::fs::Permissions::from_mode(0o640))
            .expect("chmod 640");
        let err = load_vault_key_file(&group).expect_err("0640 key must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        // 3. Valid owner-private (0600) target accessed through a symlink -> fail closed
        let valid_target = scratch.path().join("target.key");
        std::fs::write(&valid_target, "5a".repeat(32)).expect("write target key");
        std::fs::set_permissions(&valid_target, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        let link = scratch.path().join("link.key");
        std::os::unix::fs::symlink(&valid_target, &link).expect("symlink");
        let err = load_vault_key_file(&link).expect_err("symlink key must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(
            err.to_string().contains("symlink"),
            "unexpected symlink error: {err}"
        );

        // 4. Non-regular file (directory) -> fail closed
        let dir_err =
            load_vault_key_file(scratch.path()).expect_err("directory path must fail closed");
        assert_eq!(dir_err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(dir_err.to_string().contains("regular file"));

        // 5. Oversized file (> 256 bytes) -> fail closed
        let oversized = scratch.path().join("oversized.key");
        std::fs::write(&oversized, vec![b'a'; 257]).expect("write oversized key");
        std::fs::set_permissions(&oversized, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        let err = load_vault_key_file(&oversized).expect_err("oversized key must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("metadata exceeds 256-byte cap"));

        // 6. Stream exceeding 256 bytes in parse_and_zeroize_vault_key_buf -> fail closed & zeroized
        let mut stream_buf = vec![b'f'; 257];
        let err = parse_and_zeroize_vault_key_buf(&mut stream_buf)
            .expect_err("257-byte buffer must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("stream exceeds 256-byte cap"));
        assert!(
            stream_buf.iter().all(|&b| b == 0),
            "buffer must be zeroized on error"
        );

        // 7. Bad hex (non-hex char, bad length, invalid UTF-8 non-32-byte) -> fail closed
        let bad_hex = scratch.path().join("bad-hex.key");
        std::fs::write(&bad_hex, "zz".repeat(32)).expect("write bad hex");
        std::fs::set_permissions(&bad_hex, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        assert_eq!(
            load_vault_key_file(&bad_hex)
                .expect_err("bad hex must fail")
                .kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(parse_vault_key_bytes(b"short").is_err());
        assert!(parse_vault_key_bytes(&[0xFF; 33]).is_err());

        // 8. All-zero keys (both raw 32-byte and 64-char hex) -> fail closed
        let zero_hex = scratch.path().join("zero-hex.key");
        std::fs::write(&zero_hex, "00".repeat(32)).expect("write zero hex");
        std::fs::set_permissions(&zero_hex, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        let err = load_vault_key_file(&zero_hex).expect_err("all-zero hex key must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("all zeros"));

        let zero_raw = scratch.path().join("zero-raw.key");
        std::fs::write(&zero_raw, [0u8; 32]).expect("write zero raw");
        std::fs::set_permissions(&zero_raw, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        let err = load_vault_key_file(&zero_raw).expect_err("all-zero raw key must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("all zeros"));
    }

    #[test]
    fn vault_key_file_loads_owner_private_raw_and_hex_including_256_byte_boundary() {
        let scratch = deep_diff_forge_testkit::Scratch::new("mcp-uds-valid-keys");

        // 1. Owner-private (0600) raw 32-byte key
        let raw_path = scratch.path().join("raw.key");
        let expected_raw = [0xA5u8; 32];
        std::fs::write(&raw_path, expected_raw).expect("write raw key");
        std::fs::set_permissions(&raw_path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        assert_eq!(
            load_vault_key_file(&raw_path)
                .expect("raw key must load")
                .as_bytes(),
            &expected_raw
        );

        // 2. Owner-private (0600) 64-char mixed-case hex key padded to exact 256-byte boundary
        let hex_path = scratch.path().join("hex.key");
        let mut padded = "5aA5".repeat(16);
        padded.push_str(&" ".repeat(256 - 64));
        assert_eq!(padded.len(), 256);
        std::fs::write(&hex_path, padded.as_bytes()).expect("write hex key");
        std::fs::set_permissions(&hex_path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        let mut expected_hex = [0u8; 32];
        for (i, slot) in expected_hex.iter_mut().enumerate() {
            *slot = if i % 2 == 0 { 0x5A } else { 0xA5 };
        }
        assert_eq!(
            load_vault_key_file(&hex_path)
                .expect("256-byte padded hex key must load")
                .as_bytes(),
            &expected_hex
        );

        // 3. Direct buffer zeroization and Debug redaction check on success
        let mut buf = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_vec();
        let parsed = parse_and_zeroize_vault_key_buf(&mut buf).expect("valid hex");
        assert_eq!(parsed.as_bytes()[0], 0x01);
        assert_eq!(parsed.as_bytes()[1], 0x23);
        assert_eq!(parsed.as_bytes()[7], 0xEF);
        assert_eq!(format!("{parsed:?}"), "VaultKey([REDACTED])");
        assert!(
            buf.iter().all(|&b| b == 0),
            "buffer must be zeroized after parse"
        );
    }

    #[test]
    fn authenticate_peer_verifies_so_peercred_and_rejects_mismatched_uid() {
        let me = current_euid();
        let (a, b) = UnixStream::pair().expect("unix stream pair");
        assert_eq!(authenticate_peer(&a, me).expect("same uid must pass"), me);
        assert_eq!(
            peer_euid(&b).expect("peer_euid must match"),
            me,
            "SO_PEERCRED peer_uid must equal current_euid"
        );
        let wrong_uid = me.wrapping_add(1);
        let err = authenticate_peer(&a, wrong_uid).expect_err("mismatched uid must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn live_af_unix_0600_bind_verifies_peer_uid_and_round_trips_callback() {
        let scratch = deep_diff_forge_testkit::Scratch::new("mcp-uds-live");
        let sock_dir = scratch.path().join("rt");
        std::fs::create_dir_all(&sock_dir).expect("mkdir rt");
        std::fs::set_permissions(&sock_dir, std::fs::Permissions::from_mode(0o700))
            .expect("chmod 700");
        let sock_path = sock_dir.join("mcp.sock");

        let (bound_path, bound) =
            bind_mcp_socket(&sock_path.to_string_lossy()).expect("bind explicit uds");
        assert_eq!(bound_path, sock_path);
        let mode = std::fs::symlink_metadata(&sock_path)
            .expect("stat socket")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "bound MCP socket must have mode 0600");

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let _server = std::thread::spawn(move || {
            let res = serve_bound_listener(
                &bound,
                MAX_MCP_UDS_PEERS,
                &stop_bg,
                Some(1),
                Arc::new(|mut stream: UnixStream, peer_uid: u32| {
                    assert_eq!(
                        stream.read_timeout().expect("get read timeout"),
                        Some(PEER_IO_TIMEOUT)
                    );
                    assert_eq!(
                        stream.write_timeout().expect("get write timeout"),
                        Some(PEER_IO_TIMEOUT)
                    );
                    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                    let mut req = String::new();
                    reader.read_line(&mut req).expect("read request");
                    let reply = format!("{{\"peer_uid\":{peer_uid},\"echo\":{}}}\n", req.trim());
                    stream.write_all(reply.as_bytes()).expect("write reply");
                    stream.flush().expect("flush reply");
                }),
            );
            drop(done_tx.send(res));
        });

        let mut client = UnixStream::connect(&sock_path).expect("connect to UDS");
        client
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("client read timeout");
        let expected_uid = peer_euid(&client).expect("client peer_euid");
        assert_eq!(expected_uid, current_euid());
        client.write_all(b"\"ping\"\n").expect("write ping");
        client.flush().expect("flush ping");
        let mut reader = BufReader::new(client);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read reply");
        drop(reader);

        wait_server_exit(&done_rx, &stop, &sock_path).expect("server exited cleanly");
        let v: serde_json::Value = serde_json::from_str(&line).expect("parse reply json");
        assert_eq!(v["peer_uid"].as_u64(), Some(u64::from(expected_uid)));
        assert_eq!(v["echo"].as_str(), Some("ping"));
    }

    #[test]
    fn saturation_guard_rejects_excess_peer_with_code_8_and_recovers_on_drop() {
        let scratch = deep_diff_forge_testkit::Scratch::new("mcp-uds-sat");
        let sock_dir = scratch.path().join("rt");
        std::fs::create_dir_all(&sock_dir).expect("mkdir rt");
        std::fs::set_permissions(&sock_dir, std::fs::Permissions::from_mode(0o700))
            .expect("chmod 700");
        let sock_path = sock_dir.join("mcp-sat.sock");

        let (_path, bound) =
            bind_mcp_socket(&sock_path.to_string_lossy()).expect("bind explicit sat uds");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = std::sync::Mutex::new(release_rx);
        let (done_tx, done_rx) = std::sync::mpsc::channel();

        let active = Arc::new(AtomicUsize::new(0));
        let server_active = Arc::clone(&active);
        let _server = std::thread::spawn(move || {
            let res = serve_counted(
                &bound,
                1,
                &stop_bg,
                Some(3),
                Arc::new(move |mut stream: UnixStream, peer_uid: u32| {
                    entered_tx.send(peer_uid).ok();
                    release_rx
                        .lock()
                        .expect("lock rx")
                        .recv_timeout(Duration::from_secs(15))
                        .expect("peer release");
                    if writeln!(stream, "{{\"admitted\":{peer_uid}}}").is_ok() {
                        drop(stream.flush());
                    }
                }),
                &server_active,
            );
            drop(done_tx.send(res));
        });

        // Peer 1 connects and holds the single active slot (max_active_peers = 1).
        let client1 = UnixStream::connect(&sock_path).expect("connect client 1");
        client1
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("client1 read timeout");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("client 1 admitted"),
            current_euid()
        );

        // Peer 2 connects while Peer 1 still holds the slot -> must receive JSON-RPC error code 8.
        let client2 = UnixStream::connect(&sock_path).expect("connect saturated client 2");
        client2
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("client2 read timeout");
        let mut reader2 = BufReader::new(client2);
        let mut sat_line = String::new();
        reader2
            .read_line(&mut sat_line)
            .expect("read saturation json");
        let v: serde_json::Value = serde_json::from_str(&sat_line).expect("parse saturation json");
        assert_eq!(v["error"]["code"].as_i64(), Some(PEER_SATURATED_CODE));

        // The reply is written before the callback returns and releases the slot.
        release_tx.send(()).expect("release client 1");
        let mut reader1 = BufReader::new(client1);
        let mut line1 = String::new();
        reader1.read_line(&mut line1).expect("read client 1 reply");
        assert!(line1.contains("\"admitted\""));

        assert!(wait_until(Duration::from_secs(5), || {
            active.load(Ordering::Acquire) == 0
        }));

        // Peer 3 connects after Peer 1 finished -> must be admitted into the freed slot.
        let client3 = UnixStream::connect(&sock_path).expect("connect client 3");
        client3
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("client3 read timeout");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("client 3 admitted"),
            current_euid()
        );
        release_tx.send(()).expect("release client 3");
        let mut reader3 = BufReader::new(client3);
        let mut line3 = String::new();
        reader3.read_line(&mut line3).expect("read client 3 reply");
        assert!(line3.contains("\"admitted\""));

        wait_server_exit(&done_rx, &stop, &sock_path).expect("server exited cleanly");
    }

    #[test]
    fn sequential_connections_reap_finished_join_handles_with_zero_growth() {
        let mut handles = Vec::new();
        let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();

        for _ in 0..5 {
            let finished = std::thread::spawn(|| {});
            while !finished.is_finished() {
                std::thread::yield_now();
            }
            handles.push(finished);
            reap_finished_handles(&mut handles);
            assert!(
                handles.is_empty(),
                "finished JoinHandles must be reaped immediately (zero handle growth)"
            );
        }

        // Add one still-running handle and one finished handle; only the finished one is reaped.
        let running = std::thread::spawn(move || {
            hold_rx.recv().ok();
        });
        let finished = std::thread::spawn(|| {});
        while !finished.is_finished() {
            std::thread::yield_now();
        }
        handles.push(running);
        handles.push(finished);
        assert_eq!(handles.len(), 2);

        reap_finished_handles(&mut handles);
        assert_eq!(handles.len(), 1, "only running handle must remain");
        assert!(!handles[0].is_finished());

        drop(hold_tx);
        while !handles[0].is_finished() {
            std::thread::yield_now();
        }
        reap_finished_handles(&mut handles);
        assert!(handles.is_empty(), "all handles must be reaped once done");
    }

    fn bind_test_socket(
        prefix: &str,
        name: &str,
    ) -> (deep_diff_forge_testkit::Scratch, PathBuf, BoundListener) {
        let scratch = deep_diff_forge_testkit::Scratch::new(prefix);
        let sock_dir = scratch.path().join("rt");
        std::fs::create_dir_all(&sock_dir).expect("mkdir rt");
        std::fs::set_permissions(&sock_dir, std::fs::Permissions::from_mode(0o700))
            .expect("chmod 700");
        let sock_path = sock_dir.join(name);
        let (_path, bound) =
            bind_mcp_socket(&sock_path.to_string_lossy()).expect("bind explicit test uds");
        (scratch, sock_path, bound)
    }

    fn connect_test_peer(sock_path: &Path) -> (UnixStream, BufReader<UnixStream>) {
        let stream = UnixStream::connect(sock_path).expect("connect test peer");
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("peer read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .expect("peer write timeout");
        let reader = BufReader::new(stream.try_clone().expect("clone peer stream"));
        (stream, reader)
    }

    fn send_and_read(
        writer: &mut UnixStream,
        reader: &mut BufReader<UnixStream>,
        request: &serde_json::Value,
    ) -> serde_json::Value {
        let mut line = request.to_string();
        line.push('\n');
        writer.write_all(line.as_bytes()).expect("write request");
        writer.flush().expect("flush request");
        let mut reply = String::new();
        let n = reader.read_line(&mut reply).expect("read reply");
        assert!(n > 0, "expected JSON-RPC reply line, got EOF");
        serde_json::from_str(&reply).expect("parse reply json")
    }

    fn modern_ping(id: i64) -> serde_json::Value {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "ping",
            "params": {
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": crate::mcp::MODERN,
                    "io.modelcontextprotocol/clientCapabilities": {},
                }
            }
        })
    }

    fn attested_tools_list(id: i64, nonce: u64, mac_hex: &str) -> serde_json::Value {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/list",
            "params": {
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": crate::mcp::MODERN,
                    "io.modelcontextprotocol/clientCapabilities": {},
                    "io.deep-diff-forge/vaultAttestation": {
                        "nonce": nonce,
                        "mac": mac_hex,
                    }
                }
            }
        })
    }

    fn assert_vault_locked_error(reply: &serde_json::Value, context: &str) {
        assert_eq!(
            reply["error"]["code"].as_i64(),
            Some(MCP_CAPABILITY_LOCKED),
            "{context}: {reply}"
        );
        assert_eq!(
            reply["error"]["message"].as_str(),
            Some(OPAQUE_MCP_REFUSAL_MSG),
            "{context}: {reply}"
        );
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "test helper polls async socket listener state with bounded deadline"
    )]
    fn wait_until(deadline: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        pred()
    }

    #[test]
    fn listener_byte_budget_caps_concurrent_bytes_tracks_telemetry_and_releases_on_drop() {
        // 1. Single-threaded boundary, overflow, and idempotent release_all checks.
        let single = ListenerByteBudget::new(256, 2);
        {
            let mut permit = single.new_permit();
            assert!(permit.try_grow(0).is_ok());
            assert!(permit.try_grow(usize::MAX).is_err());
            assert!(permit.try_grow(257).is_err());
            assert_eq!(single.rejected_bytes_count(), 2);
            assert!(permit.try_grow(100).is_ok());
            assert_eq!(single.in_flight_bytes(), 100);
            assert_eq!(single.peak_bytes(), 100);
            permit.release_all();
            permit.release_all();
            assert_eq!(single.in_flight_bytes(), 0);
        }
        assert_eq!(single.in_flight_bytes(), 0);

        // 2. Concurrent byte reservations across 4 threads against a 256-byte cap.
        // 4 threads x 3 attempts x 64 B = 768 B attempted; exactly 4 grants (256 B) must succeed.
        let budget = ListenerByteBudget::new(256, 2);
        let start_barrier = Arc::new(Barrier::new(4));
        let hold_barrier = Arc::new(Barrier::new(4));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let b = Arc::clone(&budget);
                let sb = Arc::clone(&start_barrier);
                let hb = Arc::clone(&hold_barrier);
                std::thread::spawn(move || {
                    let mut permit = b.new_permit();
                    sb.wait();
                    let (mut granted, mut denied) = (0usize, 0usize);
                    for _ in 0..3 {
                        if permit.try_grow(64).is_ok() {
                            granted += 1;
                        } else {
                            denied += 1;
                        }
                    }
                    hb.wait();
                    assert!(b.in_flight_bytes() <= 256);
                    assert!(b.peak_bytes() <= 256);
                    (granted, denied)
                })
            })
            .collect();
        let (total_granted, total_denied) = threads.into_iter().fold((0, 0), |(g, d), h| {
            let (tg, td) = h.join().expect("budget worker thread");
            (g + tg, d + td)
        });
        assert_eq!(total_granted, 4, "exact 256 / 64 grants must succeed");
        assert_eq!(total_denied, 8, "remaining 8 attempts must be rejected");
        assert_eq!(budget.peak_bytes(), 256);
        assert_eq!(budget.rejected_bytes_count(), 8);
        assert_eq!(budget.in_flight_bytes(), 0);

        // 3. Panic-safe RAII drop releases reserved bytes even on unwind.
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut permit = budget.new_permit();
            assert!(permit.try_grow(128).is_ok());
            assert_eq!(budget.in_flight_bytes(), 128);
            panic!("simulated worker unwind");
        }));
        assert!(unwind.is_err());
        assert_eq!(budget.in_flight_bytes(), 0);

        // 4. WorkPermit saturation, rejection counter, and drop release.
        let w1 = budget.try_acquire_work().expect("work permit 1");
        let w2 = budget.try_acquire_work().expect("work permit 2");
        assert!(budget.try_acquire_work().is_none());
        assert_eq!(budget.rejected_work_count(), 1);
        drop(w1);
        let w3 = budget.try_acquire_work().expect("work permit 3 after drop");
        assert!(budget.try_acquire_work().is_none());
        assert_eq!(budget.rejected_work_count(), 2);
        drop(w2);
        drop(w3);
        let w4 = budget.try_acquire_work().expect("work permit 4");
        let w5 = budget.try_acquire_work().expect("work permit 5");
        assert!(budget.try_acquire_work().is_none());
        assert_eq!(budget.rejected_work_count(), 3);
        drop(w4);
        drop(w5);
    }

    #[test]
    fn serve_bound_listener_enforces_shared_byte_budget_with_code_8() {
        let (_scratch, sock_path, bound) =
            bind_test_socket("mcp-uds-byte-budget", "mcp-budget.sock");
        let budget = ListenerByteBudget::new(256, MAX_MCP_UDS_INFLIGHT_WORK);
        let budget_bg = Arc::clone(&budget);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let (done_tx, done_rx) = std::sync::mpsc::channel();

        let _server = std::thread::spawn(move || {
            let res = serve_bound_listener(
                &bound,
                MAX_MCP_UDS_PEERS,
                &stop_bg,
                Some(2),
                Arc::new(move |stream: UnixStream, peer_uid: u32| {
                    let _ = crate::mcp::serve_unix_stream(
                        &stream,
                        peer_uid,
                        Vec::new(),
                        None,
                        Some(Arc::clone(&budget_bg)),
                    );
                }),
            );
            drop(done_tx.send(res));
        });

        // Connection 1 sends 200 raw bytes without '\n', holding 200 of the 256-byte budget.
        let mut client1 = UnixStream::connect(&sock_path).expect("connect client 1");
        client1
            .set_write_timeout(Some(Duration::from_secs(1)))
            .expect("client1 write timeout");
        client1
            .write_all(&[b' '; 200])
            .expect("write partial line on client 1");
        client1.flush().expect("flush client 1");
        assert!(
            wait_until(Duration::from_secs(1), || budget.in_flight_bytes() >= 200),
            "expected client 1 to reserve 200 bytes, got {}",
            budget.in_flight_bytes()
        );

        // Connection 2 sends a complete modern ping (> 56 remaining bytes) -> rejected with code 8.
        let (mut client2, mut reader2) = connect_test_peer(&sock_path);
        let ping = modern_ping(1);
        assert!(
            ping.to_string().len() > 56,
            "ping request must exceed remaining 56-byte headroom"
        );
        let saturated = send_and_read(&mut client2, &mut reader2, &ping);
        assert_eq!(
            saturated["error"]["code"].as_i64(),
            Some(PEER_SATURATED_CODE),
            "expected JSON-RPC code 8 on listener byte budget exhaustion: {saturated}"
        );
        assert!(budget.rejected_bytes_count() >= 1);

        // Connection 1 completes its whitespace-only line and closes, releasing its 200 bytes.
        client1.write_all(b"\n").expect("finish client 1 line");
        client1.flush().expect("flush client 1 newline");
        drop(client1);
        assert!(
            wait_until(Duration::from_secs(1), || budget.in_flight_bytes() == 0),
            "expected budget to return to 0 after client 1 finished, got {}",
            budget.in_flight_bytes()
        );

        // Connection 2 retries the exact same ping -> succeeds now that the budget recovered.
        let ok = send_and_read(&mut client2, &mut reader2, &ping);
        assert_eq!(ok["id"], 1, "expected recovered ping response: {ok}");
        assert!(ok["result"].is_object(), "expected ping result: {ok}");
        drop(reader2);
        drop(client2);

        wait_server_exit(&done_rx, &stop, &sock_path).expect("server exited cleanly");
        assert_eq!(budget.in_flight_bytes(), 0);
        assert!((200..=256).contains(&budget.peak_bytes()));
    }

    #[test]
    fn serve_bound_listener_shared_vault_ledger_blocks_replay_and_three_strike_across_connections()
    {
        let (_scratch, sock_path, bound) =
            bind_test_socket("mcp-uds-vault-ledger", "mcp-vault.sock");
        let mut raw_key = [0x5Au8; 32];
        let vault_key =
            Arc::new(VaultKey::from_owned_mut(&mut raw_key).expect("non-zero test vault key"));
        assert!(
            raw_key.iter().all(|&b| b == 0),
            "VaultKey::from_owned_mut must zero stack buffer"
        );
        let vault_ledger = crate::mcp::SharedVaultLedger::new(Arc::clone(&vault_key));
        let ledger_bg = Arc::clone(&vault_ledger);
        let budget =
            ListenerByteBudget::new(MAX_MCP_UDS_AGGREGATE_BYTES, MAX_MCP_UDS_INFLIGHT_WORK);
        let budget_bg = Arc::clone(&budget);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let (done_tx, done_rx) = std::sync::mpsc::channel();

        let _server = std::thread::spawn(move || {
            let res = serve_bound_listener(
                &bound,
                MAX_MCP_UDS_PEERS,
                &stop_bg,
                Some(2),
                Arc::new(move |stream: UnixStream, peer_uid: u32| {
                    let _ = crate::mcp::serve_unix_stream(
                        &stream,
                        peer_uid,
                        Vec::new(),
                        Some(Arc::clone(&ledger_bg)),
                        Some(Arc::clone(&budget_bg)),
                    );
                }),
            );
            drop(done_tx.send(res));
        });

        let uid = current_euid();
        let list_digest = sha256(b"tools/list");
        let mint = |nonce: u64| {
            VaultCapabilityToken::mint(vault_key.as_bytes(), uid, nonce, "tools/list", &list_digest)
                .expect("mint token")
                .mac_hex()
        };
        let mac_7 = mint(7);
        let mac_10 = mint(10);
        let mac_11 = mint(11);
        let forged_mac = "00".repeat(32);

        // Connection 1: 1 valid attested call (nonce 7) + 2 invalid probes (strikes 1 & 2).
        {
            let (mut conn1, mut reader1) = connect_test_peer(&sock_path);
            let ok1 = send_and_read(&mut conn1, &mut reader1, &attested_tools_list(1, 7, &mac_7));
            assert_eq!(ok1["result"]["tools"].as_array().map(Vec::len), Some(11));

            let s1 = send_and_read(
                &mut conn1,
                &mut reader1,
                &attested_tools_list(2, 8, &forged_mac),
            );
            assert_vault_locked_error(&s1, "strike 1 on conn 1");

            let s2 = send_and_read(
                &mut conn1,
                &mut reader1,
                &attested_tools_list(3, 9, &forged_mac),
            );
            assert_vault_locked_error(&s2, "strike 2 on conn 1");
        }

        // Connection 2 (separate UnixStream): fresh nonce 10 succeeds (2 strikes), then replaying
        // nonce 7 from conn 1 fails & triggers strike 3, locking ping and fresh nonce 11.
        {
            let (mut conn2, mut reader2) = connect_test_peer(&sock_path);
            let ok2 = send_and_read(
                &mut conn2,
                &mut reader2,
                &attested_tools_list(4, 10, &mac_10),
            );
            assert_eq!(ok2["result"]["tools"].as_array().map(Vec::len), Some(11));

            let replay_s3 =
                send_and_read(&mut conn2, &mut reader2, &attested_tools_list(5, 7, &mac_7));
            assert_vault_locked_error(&replay_s3, "replayed nonce 7 from conn 1 on conn 2");

            let locked_ping = send_and_read(&mut conn2, &mut reader2, &modern_ping(6));
            assert_vault_locked_error(&locked_ping, "3-strike lockout must refuse ping on conn 2");

            let locked_fresh = send_and_read(
                &mut conn2,
                &mut reader2,
                &attested_tools_list(7, 11, &mac_11),
            );
            assert_vault_locked_error(&locked_fresh, "locked breaker must refuse fresh token");
        }

        wait_server_exit(&done_rx, &stop, &sock_path).expect("server exited cleanly");
        assert_eq!(budget.in_flight_bytes(), 0);
    }
}
