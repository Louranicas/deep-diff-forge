//! Hardened pure-Rust `AF_UNIX` (`0o600`, `SO_PEERCRED`) MCP transport (`II-MH-04`).
//!
//! Binds owner-private Unix domain sockets via `deep_diff_forge_daemon::{bind_explicit, bind_secure}`,
//! verifies kernel peer credentials (`SO_PEERCRED` / `getpeereid`) on every accepted stream,
//! enforces bounded I/O timeouts (`PEER_IO_TIMEOUT`) and fail-closed concurrency saturation
//! (`MAX_MCP_UDS_PEERS` = `32`, JSON-RPC error code `8`), reaps finished worker `JoinHandle`s on
//! every accept, and loads owner-private (`0o600`/`0o400`, non-symlink, `O_NOFOLLOW`, bounded
//! `Read::take(257)`, zeroized, non-zero) 32-byte vault keys.

#![forbid(unsafe_code)]

use std::io::{Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use deep_diff_forge_daemon::{
    BoundListener, bind_explicit, bind_secure, current_euid, default_mcp_socket_path, peer_euid,
    require_peer_user,
};

/// JSON-RPC saturation error code returned when all `max_active_peers` slots are occupied.
pub(crate) const PEER_SATURATED_CODE: i64 = 8;

/// Maximum concurrent active MCP `AF_UNIX` peer connections admitted at once.
pub(crate) const MAX_MCP_UDS_PEERS: usize = 32;

/// Bounded read and write socket timeout applied to every accepted MCP `AF_UNIX` stream.
pub(crate) const PEER_IO_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum size in bytes of a vault key file on disk or stream.
const MAX_VAULT_KEY_FILE_BYTES: u64 = 256;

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
/// either 32 raw bytes or 64 trimmed ASCII hex characters (refusing all-zero keys).
pub(crate) fn load_vault_key_file(path: &Path) -> std::io::Result<[u8; 32]> {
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
    std::io::Read::take(&file, 257).read_to_end(&mut bytes)?;
    parse_and_zeroize_vault_key_buf(&mut bytes)
}

/// Validate the bounded byte buffer, parse the 32-byte key, and unconditionally zeroize `bytes`.
fn parse_and_zeroize_vault_key_buf(bytes: &mut [u8]) -> std::io::Result<[u8; 32]> {
    let result = if bytes.len() > 256 {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "vault key stream exceeds 256-byte cap",
        ))
    } else {
        parse_vault_key_bytes(bytes)
    };
    bytes.fill(0);
    result
}

/// Parse 32 raw key bytes or 64 trimmed ASCII hex chars into `[u8; 32]`, refusing `[0u8; 32]`.
pub(crate) fn parse_vault_key_bytes(raw: &[u8]) -> std::io::Result<[u8; 32]> {
    let out = if raw.len() == 32 {
        let mut buf = [0u8; 32];
        buf.copy_from_slice(raw);
        buf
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
        let mut buf = [0u8; 32];
        for (&[hi_ch, lo_ch], slot) in trimmed
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .zip(buf.iter_mut())
        {
            let hi = hex_nibble(hi_ch)?;
            let lo = hex_nibble(lo_ch)?;
            *slot = (hi << 4) + lo;
        }
        buf
    };
    if out == [0u8; 32] {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "vault key must not be all zeros",
        ));
    }
    Ok(out)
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
/// verification, bounded `PEER_IO_TIMEOUT`, and `MAX_MCP_UDS_PEERS` saturation enforcement.
pub(crate) fn serve_unix_socket(
    socket_arg: &str,
    allowed_repos: Vec<PathBuf>,
    vault_key: Option<[u8; 32]>,
) -> std::io::Result<()> {
    let (_path, bound) = bind_mcp_socket(socket_arg)?;
    let stop = Arc::new(AtomicBool::new(false));
    serve_bound_listener(
        &bound,
        MAX_MCP_UDS_PEERS,
        &stop,
        None,
        Arc::new(move |stream: UnixStream, peer_uid: u32| {
            let _ =
                crate::mcp::serve_unix_stream(&stream, peer_uid, allowed_repos.clone(), vault_key);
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
    let expected_uid = current_euid();
    let active = Arc::new(AtomicUsize::new(0));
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
        if let Some(slot) = try_acquire_peer_slot(&active, max_active_peers) {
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
    use std::io::{BufRead as _, BufReader};
    use std::os::unix::fs::PermissionsExt as _;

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
            load_vault_key_file(&raw_path).expect("raw key must load"),
            expected_raw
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
            load_vault_key_file(&hex_path).expect("256-byte padded hex key must load"),
            expected_hex
        );

        // 3. Direct buffer zeroization check on success
        let mut buf = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_vec();
        let parsed = parse_and_zeroize_vault_key_buf(&mut buf).expect("valid hex");
        assert_eq!(parsed[0], 0x01);
        assert_eq!(parsed[1], 0x23);
        assert_eq!(parsed[7], 0xEF);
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

        let _server = std::thread::spawn(move || {
            let res = serve_bound_listener(
                &bound,
                1,
                &stop_bg,
                Some(3),
                Arc::new(move |mut stream: UnixStream, peer_uid: u32| {
                    entered_tx.send(peer_uid).ok();
                    release_rx
                        .lock()
                        .expect("lock rx")
                        .recv_timeout(Duration::from_millis(500))
                        .ok();
                    if writeln!(stream, "{{\"admitted\":{peer_uid}}}").is_ok() {
                        drop(stream.flush());
                    }
                }),
            );
            drop(done_tx.send(res));
        });

        // Peer 1 connects and holds the single active slot (max_active_peers = 1).
        let client1 = UnixStream::connect(&sock_path).expect("connect client 1");
        client1
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("client1 read timeout");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_millis(500))
                .expect("client 1 admitted"),
            current_euid()
        );

        // Peer 2 connects while Peer 1 still holds the slot -> must receive JSON-RPC error code 8.
        let client2 = UnixStream::connect(&sock_path).expect("connect saturated client 2");
        client2
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("client2 read timeout");
        let mut reader2 = BufReader::new(client2);
        let mut sat_line = String::new();
        reader2
            .read_line(&mut sat_line)
            .expect("read saturation json");
        let v: serde_json::Value = serde_json::from_str(&sat_line).expect("parse saturation json");
        assert_eq!(v["error"]["code"].as_i64(), Some(PEER_SATURATED_CODE));

        // Release Peer 1 and read its response so its PeerSlotGuard drops.
        release_tx.send(()).expect("release client 1");
        let mut reader1 = BufReader::new(client1);
        let mut line1 = String::new();
        reader1.read_line(&mut line1).expect("read client 1 reply");
        assert!(line1.contains("\"admitted\""));

        // Peer 3 connects after Peer 1 finished -> must be admitted into the freed slot.
        let client3 = UnixStream::connect(&sock_path).expect("connect client 3");
        client3
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("client3 read timeout");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_millis(500))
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
}
