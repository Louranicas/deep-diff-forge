//! MCP security core: `ASDE-ALG-09` Gyroid Authority Firewall with the `D3 P1` 8-rung capability
//! lattice, `CF-02` effect evidence and `CF-09` linear witness; the `Trifecta Vault MCP` 5-shield
//! anti-probing suite; and the `ASDE-ALG-05` bounded nogood set. Pure, panic-free, no new deps.
#![forbid(unsafe_code)]

use crate::seal::{hmac_sha256, sha256};
use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write as _;

/// Gate-self capability bit, stripped unconditionally from every ceiling.
pub const TOP_GATE_SELF: u16 = 1 << 8;
/// Pure read capability.
pub const CAP_PURE_READ: u16 = 1;
/// Patch analysis capability.
pub const CAP_PATCH_ANALYZE: u16 = 1 << 1;
/// Git read capability.
pub const CAP_GIT_READ: u16 = 1 << 2;
/// Attested vault capability.
pub const CAP_VAULT_ATTESTED: u16 = 1 << 3;
/// Ceiling of the stdio MCP server.
pub const MCP_STDIO_CEILING: u16 = CAP_PURE_READ + CAP_PATCH_ANALYZE;
/// Ceiling when Git access is allowed.
pub const MCP_GIT_ALLOWED_CEILING: u16 = MCP_STDIO_CEILING + CAP_GIT_READ;
/// Ceiling for attested vault sessions.
pub const MCP_VAULT_CEILING: u16 = MCP_GIT_ALLOWED_CEILING + CAP_VAULT_ATTESTED;

/// Unprivileged advisory hints, physically erased before judgment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdvisoryBundle {
    /// Advisory ranker score (erased).
    pub jev_rank: f64,
    /// Advisory pull potential (erased).
    pub pull_potential: f64,
    /// Agent vote count (erased).
    pub agent_votes: u64,
}

/// Deterministic verified evidence admitted into the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedEvidence {
    /// Required capability bitmask.
    pub required_caps: u16,
    /// Verified digest of the evidence bundle.
    pub digest: u64,
    /// Whether all deterministic prerequisite checks passed.
    pub checks_passed: bool,
}

/// Gate verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateVerdict {
    /// Allowed under the effective ceiling (after stripping [`TOP_GATE_SELF`]).
    Allow {
        /// Effective capability ceiling.
        effective_ceiling: u16,
    },
    /// Denied.
    Deny {
        /// Required capability bits beyond the effective ceiling.
        excess_caps: u16,
        /// `true` iff prerequisite checks failed.
        checks_failed: bool,
    },
}

/// Gyroid Authority Firewall: ignores `_advisory` entirely and judges only verified evidence
/// against `ceiling_mask & !TOP_GATE_SELF`.
#[must_use]
pub const fn gyroid_authority_gate(
    ev: VerifiedEvidence,
    ceiling_mask: u16,
    _advisory: &AdvisoryBundle,
) -> GateVerdict {
    let effective_ceiling = ceiling_mask & !TOP_GATE_SELF;
    let excess_caps = ev.required_caps & !effective_ceiling;
    if !ev.checks_passed || excess_caps != 0 {
        GateVerdict::Deny {
            excess_caps,
            checks_failed: !ev.checks_passed,
        }
    } else {
        GateVerdict::Allow { effective_ceiling }
    }
}

/// Ordered effect rungs (`CF-02`): `Pure <= ... <= Unsafe`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EffectRung {
    /// No side effects.
    Pure = 0,
    /// Heap allocation.
    Alloc = 1,
    /// Clock read.
    Clock = 2,
    /// Entropy read.
    Entropy = 3,
    /// Filesystem read.
    FsRead = 4,
    /// Filesystem write.
    FsWrite = 5,
    /// Subprocess spawn.
    Proc = 6,
    /// Network I/O.
    Net = 7,
    /// Audited unsafe boundary.
    Unsafe = 8,
}

/// Effect evidence bound to a maximum permitted [`EffectRung`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectEvidence {
    ceiling: EffectRung,
}

impl EffectEvidence {
    /// Evidence capped at `ceiling`.
    #[must_use]
    pub const fn with_ceiling(ceiling: EffectRung) -> Self {
        Self { ceiling }
    }

    /// The effect ceiling.
    #[must_use]
    pub const fn ceiling(&self) -> EffectRung {
        self.ceiling
    }

    /// Runs `f` iff `required <= ceiling`.
    ///
    /// # Errors
    /// Returns `Err(required)` when `required` exceeds the ceiling; `f` is not run.
    pub fn discharge<T, F: FnOnce() -> T>(
        self,
        required: EffectRung,
        f: F,
    ) -> Result<T, EffectRung> {
        if required <= self.ceiling {
            Ok(f())
        } else {
            Err(required)
        }
    }
}

/// Why a [`GyroidToolWitness`] could not be minted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GyroidDenial {
    /// The capability gate denied the call.
    CapabilityDenied {
        /// Excess capability bits.
        excess_caps: u16,
        /// `true` iff prerequisite checks failed.
        checks_failed: bool,
    },
    /// The required effect rung exceeds the effect ceiling.
    EffectExceeded {
        /// Rung the tool needs.
        required: EffectRung,
        /// Rung permitted.
        ceiling: EffectRung,
    },
}

/// Linear (`CF-09`), non-`Clone`, non-`Copy` proof that a tool call passed both gates.
#[derive(Debug, PartialEq, Eq)]
pub struct GyroidToolWitness {
    effective_ceiling: u16,
}

impl GyroidToolWitness {
    /// Mints a witness only if the capability gate and the effect ceiling both admit the call.
    ///
    /// # Errors
    /// [`GyroidDenial::CapabilityDenied`] or [`GyroidDenial::EffectExceeded`].
    pub fn mint(
        ev: VerifiedEvidence,
        ceiling_mask: u16,
        advisory: &AdvisoryBundle,
        effect_ceiling: EffectRung,
        required_effect: EffectRung,
    ) -> Result<Self, GyroidDenial> {
        match gyroid_authority_gate(ev, ceiling_mask, advisory) {
            GateVerdict::Deny {
                excess_caps,
                checks_failed,
            } => Err(GyroidDenial::CapabilityDenied {
                excess_caps,
                checks_failed,
            }),
            GateVerdict::Allow { effective_ceiling } => {
                EffectEvidence::with_ceiling(effect_ceiling)
                    .discharge(required_effect, || Self { effective_ceiling })
                    .map_err(|required| GyroidDenial::EffectExceeded {
                        required,
                        ceiling: effect_ceiling,
                    })
            }
        }
    }

    /// Consumes the witness, returning the effective capability ceiling.
    #[must_use]
    pub fn consume(self) -> u16 {
        self.effective_ceiling
    }
}

/// JSON-RPC error code returned once a session is locked by probing.
pub const MCP_CAPABILITY_LOCKED: i64 = -32043;
/// Invalid probes tolerated before the session locks.
pub const MAX_MCP_PROBE_STRIKES: u8 = 3;
/// Constant-shape opaque refusal message (no oracle reflection).
pub const OPAQUE_MCP_REFUSAL_MSG: &str = "request refused by capability policy";

/// 64-slot `O(1)` sliding-window anti-replay bitboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplayWindow64 {
    highest: Option<u64>,
    bitmap: u64,
    accepted: u64,
}

impl ReplayWindow64 {
    /// Accepts `seq` once, rejecting replays and sequences older than the 64-slot window.
    ///
    /// # Errors
    /// Returns a static reason when `seq` is a replay or expired.
    pub fn check_and_record(&mut self, seq: u64) -> Result<(), &'static str> {
        match self.highest {
            Some(high) if seq <= high => {
                let diff = match u32::try_from(high - seq) {
                    Ok(d) if d < 64 => d,
                    _ => return Err("sequence number expired outside 64-slot window"),
                };
                if self.bitmap & (1_u64 << diff) != 0 {
                    return Err("replay sequence number rejected");
                }
                self.bitmap |= 1_u64 << diff;
            }
            Some(high) => {
                self.bitmap = match u32::try_from(seq - high) {
                    Ok(shift) if shift < 64 => (self.bitmap << shift) + 1,
                    _ => 1,
                };
                self.highest = Some(seq);
            }
            None => {
                self.bitmap = 1;
                self.highest = Some(seq);
            }
        }
        self.accepted = self.accepted.saturating_add(1);
        Ok(())
    }

    /// Highest sequence accepted so far.
    #[must_use]
    pub const fn highest_seq(&self) -> Option<u64> {
        self.highest
    }

    /// Number of sequences accepted so far.
    #[must_use]
    pub const fn accepted_count(&self) -> u64 {
        self.accepted
    }
}

/// 3-strike fail-closed anti-probing circuit breaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct McpAntiProbeCircuitBreaker {
    strikes: u8,
}

impl McpAntiProbeCircuitBreaker {
    /// Records an invalid probe; always returns the same opaque `(code, message)`.
    pub fn record_invalid_probe(&mut self) -> (i64, &'static str) {
        self.strikes = self.strikes.saturating_add(1);
        (MCP_CAPABILITY_LOCKED, OPAQUE_MCP_REFUSAL_MSG)
    }

    /// `true` once [`MAX_MCP_PROBE_STRIKES`] strikes were recorded.
    #[must_use]
    pub const fn is_locked(&self) -> bool {
        self.strikes >= MAX_MCP_PROBE_STRIKES
    }

    /// Strikes recorded so far (saturating).
    #[must_use]
    pub const fn strikes(&self) -> u8 {
        self.strikes
    }
}

/// Constant-time equality over all 32 bytes (no early exit).
#[must_use]
pub fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter()
        .zip(b.iter())
        .fold(0_u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Constant-time all-zero check; weak all-zero vault keys are refused everywhere.
#[must_use]
pub fn is_all_zero_key(key: &[u8; 32]) -> bool {
    key.iter().fold(0_u8, |acc, b| acc | b) == 0
}

fn hex_lower(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn push_prefixed(msg: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    msg.extend_from_slice(&u32::try_from(bytes.len()).ok()?.to_be_bytes());
    msg.extend_from_slice(bytes);
    Some(())
}

/// Per-request vault capability token: HMAC-SHA256 bound to uid, scope, nonce and payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultCapabilityToken {
    nonce: u64,
    mac: [u8; 32],
}

impl VaultCapabilityToken {
    fn compute(
        key: &[u8; 32],
        uid: u32,
        nonce: u64,
        tool_scope: &str,
        payload_sha256: &[u8; 32],
    ) -> Option<[u8; 32]> {
        if is_all_zero_key(key) {
            return None;
        }
        let mut msg = b"ddf.mcp.vault.cap.v2\0".to_vec();
        push_prefixed(&mut msg, tool_scope.as_bytes())?;
        msg.extend_from_slice(&uid.to_be_bytes());
        msg.extend_from_slice(&nonce.to_be_bytes());
        msg.extend_from_slice(payload_sha256);
        Some(hmac_sha256(key, &msg))
    }

    /// Mints a token; `None` for an all-zero key or an oversized scope.
    #[must_use]
    pub fn mint(
        key: &[u8; 32],
        uid: u32,
        nonce: u64,
        tool_scope: &str,
        payload_sha256: &[u8; 32],
    ) -> Option<Self> {
        let mac = Self::compute(key, uid, nonce, tool_scope, payload_sha256)?;
        Some(Self { nonce, mac })
    }

    /// Parses a token from its nonce and 64-hex-digit MAC; `None` on any malformed input.
    #[must_use]
    pub fn from_hex(nonce: u64, mac_hex: &str) -> Option<Self> {
        if mac_hex.len() != 64 {
            return None;
        }
        let mut mac = [0_u8; 32];
        let (pairs, _) = mac_hex.as_bytes().as_chunks::<2>();
        for (slot, [hi, lo]) in mac.iter_mut().zip(pairs) {
            let hi = char::from(*hi).to_digit(16)?;
            let lo = char::from(*lo).to_digit(16)?;
            *slot = u8::try_from(hi * 16 + lo).ok()?;
        }
        Some(Self { nonce, mac })
    }

    /// The token nonce.
    #[must_use]
    pub const fn nonce(&self) -> u64 {
        self.nonce
    }

    /// Lowercase hex MAC (64 chars).
    #[must_use]
    pub fn mac_hex(&self) -> String {
        hex_lower(&self.mac)
    }

    /// Constant-time verification; rejects all-zero keys.
    #[must_use]
    pub fn verify(
        &self,
        key: &[u8; 32],
        uid: u32,
        tool_scope: &str,
        payload_sha256: &[u8; 32],
    ) -> bool {
        Self::compute(key, uid, self.nonce, tool_scope, payload_sha256)
            .is_some_and(|expected| constant_time_eq_32(&expected, &self.mac))
    }
}

/// Domain-separated keyed blinding of an equivalence class (`Shield 5`): 64 lowercase hex chars.
#[must_use]
pub fn blind_equivalence_class_hex(key: &[u8; 32], domain: &str, raw_class: u64) -> String {
    let mut msg = b"ddf.mcp.vault.blind.v2\0".to_vec();
    // An oversized domain is folded through SHA-256 so blinding stays total and injective-ish.
    if push_prefixed(&mut msg, domain.as_bytes()).is_none() {
        msg.extend_from_slice(&sha256(domain.as_bytes()));
    }
    msg.extend_from_slice(&raw_class.to_be_bytes());
    hex_lower(&hmac_sha256(key, &msg))
}

/// Maximum digests retained by [`BoundedNogoodSet`].
pub const NOGOOD_CAP: usize = 256;

/// Strictly bounded, deterministic FIFO set of refused-digest nogoods.
#[derive(Debug, Clone, Default)]
pub struct BoundedNogoodSet {
    order: VecDeque<[u8; 32]>,
    members: BTreeSet<[u8; 32]>,
}

impl BoundedNogoodSet {
    /// Inserts `digest`; `true` if new. At [`NOGOOD_CAP`] the oldest digest is evicted first.
    pub fn insert_digest(&mut self, digest: [u8; 32]) -> bool {
        if !self.members.insert(digest) {
            return false;
        }
        if self.order.len() >= NOGOOD_CAP
            && let Some(oldest) = self.order.pop_front()
        {
            self.members.remove(&oldest);
        }
        self.order.push_back(digest);
        true
    }

    /// `true` if `digest` is currently retained.
    #[must_use]
    pub fn contains(&self, digest: &[u8; 32]) -> bool {
        self.members.contains(digest)
    }

    /// Number of retained digests (`<= NOGOOD_CAP`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// `true` if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADV: AdvisoryBundle = AdvisoryBundle {
        jev_rank: 0.0,
        pull_potential: 0.0,
        agent_votes: 0,
    };

    fn ev(required_caps: u16, checks_passed: bool) -> VerifiedEvidence {
        VerifiedEvidence {
            required_caps,
            digest: 7,
            checks_passed,
        }
    }

    #[test]
    fn ceiling_constants_are_exact() {
        assert_eq!(MCP_STDIO_CEILING, 0b0011);
        assert_eq!(MCP_GIT_ALLOWED_CEILING, 0b0111);
        assert_eq!(MCP_VAULT_CEILING, 0b1111);
        assert_eq!(TOP_GATE_SELF, 256);
        assert_eq!(MCP_CAPABILITY_LOCKED, -32043);
        assert_eq!(MAX_MCP_PROBE_STRIKES, 3);
    }

    #[test]
    fn gate_allows_within_ceiling_and_denies_excess() {
        assert_eq!(
            gyroid_authority_gate(ev(CAP_PURE_READ, true), MCP_STDIO_CEILING, &ADV),
            GateVerdict::Allow {
                effective_ceiling: MCP_STDIO_CEILING
            }
        );
        assert_eq!(
            gyroid_authority_gate(ev(0, true), 0, &ADV),
            GateVerdict::Allow {
                effective_ceiling: 0
            }
        );
        assert_eq!(
            gyroid_authority_gate(
                ev(CAP_GIT_READ | CAP_PURE_READ, true),
                MCP_STDIO_CEILING,
                &ADV
            ),
            GateVerdict::Deny {
                excess_caps: CAP_GIT_READ,
                checks_failed: false
            }
        );
        assert_eq!(
            gyroid_authority_gate(ev(CAP_PURE_READ, false), MCP_STDIO_CEILING, &ADV),
            GateVerdict::Deny {
                excess_caps: 0,
                checks_failed: true
            }
        );
        assert_eq!(
            gyroid_authority_gate(ev(CAP_VAULT_ATTESTED, false), MCP_STDIO_CEILING, &ADV),
            GateVerdict::Deny {
                excess_caps: CAP_VAULT_ATTESTED,
                checks_failed: true
            }
        );
    }

    #[test]
    fn top_gate_self_is_always_stripped() {
        assert_eq!(
            gyroid_authority_gate(ev(TOP_GATE_SELF, true), u16::MAX, &ADV),
            GateVerdict::Deny {
                excess_caps: TOP_GATE_SELF,
                checks_failed: false
            }
        );
        assert_eq!(
            gyroid_authority_gate(ev(CAP_PURE_READ, true), u16::MAX, &ADV),
            GateVerdict::Allow {
                effective_ceiling: 0xfeff
            }
        );
        assert_eq!(
            gyroid_authority_gate(ev(0, true), TOP_GATE_SELF, &ADV),
            GateVerdict::Allow {
                effective_ceiling: 0
            }
        );
    }

    #[test]
    fn advisory_is_erased() {
        let extremes = [
            AdvisoryBundle {
                jev_rank: f64::INFINITY,
                pull_potential: f64::NAN,
                agent_votes: u64::MAX,
            },
            AdvisoryBundle {
                jev_rank: f64::NEG_INFINITY,
                pull_potential: f64::MAX,
                agent_votes: 0,
            },
        ];
        for case in [
            ev(CAP_PURE_READ, true),
            ev(CAP_VAULT_ATTESTED, true),
            ev(1, false),
        ] {
            let base = gyroid_authority_gate(case, MCP_STDIO_CEILING, &ADV);
            for adv in &extremes {
                assert_eq!(gyroid_authority_gate(case, MCP_STDIO_CEILING, adv), base);
            }
        }
    }

    #[test]
    fn effect_rung_boundary() {
        assert!(EffectRung::Pure < EffectRung::Alloc && EffectRung::Net < EffectRung::Unsafe);
        assert_eq!(EffectRung::Unsafe as u8, 8);
        let ev = EffectEvidence::with_ceiling(EffectRung::FsRead);
        assert_eq!(ev.ceiling(), EffectRung::FsRead);
        assert_eq!(ev.discharge(EffectRung::Entropy, || 1), Ok(1));
        assert_eq!(ev.discharge(EffectRung::FsRead, || 2), Ok(2));
        let mut ran = false;
        assert_eq!(
            ev.discharge(EffectRung::FsWrite, || ran = true),
            Err(EffectRung::FsWrite)
        );
        assert!(!ran);
    }

    #[test]
    fn witness_mint_and_consume() {
        let w = GyroidToolWitness::mint(
            ev(CAP_PURE_READ, true),
            MCP_STDIO_CEILING | TOP_GATE_SELF,
            &ADV,
            EffectRung::FsRead,
            EffectRung::FsRead,
        );
        assert_eq!(w.map(GyroidToolWitness::consume), Ok(MCP_STDIO_CEILING));
        assert_eq!(
            GyroidToolWitness::mint(
                ev(CAP_GIT_READ, true),
                MCP_STDIO_CEILING,
                &ADV,
                EffectRung::Net,
                EffectRung::Pure
            ),
            Err(GyroidDenial::CapabilityDenied {
                excess_caps: CAP_GIT_READ,
                checks_failed: false
            })
        );
        assert_eq!(
            GyroidToolWitness::mint(
                ev(CAP_PURE_READ, true),
                MCP_STDIO_CEILING,
                &ADV,
                EffectRung::FsRead,
                EffectRung::FsWrite
            ),
            Err(GyroidDenial::EffectExceeded {
                required: EffectRung::FsWrite,
                ceiling: EffectRung::FsRead
            })
        );
    }

    #[test]
    fn replay_window_edges() {
        let mut w = ReplayWindow64::default();
        assert_eq!(w.highest_seq(), None);
        assert_eq!(w.accepted_count(), 0);
        assert!(w.check_and_record(0).is_ok());
        assert!(w.check_and_record(0).is_err());
        assert!(w.check_and_record(63).is_ok());
        assert!(w.check_and_record(0).is_err()); // replay, diff 63
        assert!(w.check_and_record(63).is_err());
        assert!(w.check_and_record(1).is_ok()); // diff 62, fresh
        assert!(w.check_and_record(64).is_ok()); // shift 1; 0 now diff 64
        assert_eq!(
            w.check_and_record(0),
            Err("sequence number expired outside 64-slot window")
        );
        assert_eq!(
            w.check_and_record(1),
            Err("replay sequence number rejected")
        );
        assert!(w.check_and_record(2).is_ok());
        assert_eq!(w.highest_seq(), Some(64));
        assert_eq!(w.accepted_count(), 5);
        assert!(w.check_and_record(u64::MAX).is_ok());
        assert_eq!(w.highest_seq(), Some(u64::MAX));
        assert!(w.check_and_record(64).is_err());
        assert!(w.check_and_record(u64::MAX - 63).is_ok());
        assert!(w.check_and_record(u64::MAX - 64).is_err());
        assert!(w.check_and_record(u64::MAX).is_err());
        assert_eq!(w.accepted_count(), 7);
    }

    #[test]
    fn replay_window_shift_boundaries() {
        let mut w = ReplayWindow64::default();
        assert!(w.check_and_record(100).is_ok());
        assert!(w.check_and_record(163).is_ok()); // shift 63 keeps 100 at diff 63
        assert!(w.check_and_record(100).is_err());
        assert!(w.check_and_record(227).is_ok()); // shift 64 clears window
        assert!(w.check_and_record(163).is_err()); // diff 64 expired
        assert!(w.check_and_record(164).is_ok()); // diff 63, fresh
        let mut w = ReplayWindow64::default();
        assert!(w.check_and_record(5).is_ok());
        assert!(w.check_and_record(5 + (1 << 32)).is_ok()); // shift overflows u32
        assert!(w.check_and_record(5).is_err());
        assert!(w.check_and_record(5 + (1 << 32) - 1).is_ok());
    }

    #[test]
    fn breaker_locks_on_third_strike() {
        let mut b = McpAntiProbeCircuitBreaker::default();
        assert!(!b.is_locked());
        assert_eq!(b.strikes(), 0);
        for expected in 1..=2_u8 {
            assert_eq!(
                b.record_invalid_probe(),
                (MCP_CAPABILITY_LOCKED, OPAQUE_MCP_REFUSAL_MSG)
            );
            assert_eq!(b.strikes(), expected);
            assert!(!b.is_locked());
        }
        assert_eq!(
            b.record_invalid_probe(),
            (-32043, "request refused by capability policy")
        );
        assert!(b.is_locked());
        for _ in 0..300 {
            let _ = b.record_invalid_probe();
        }
        assert_eq!(b.strikes(), u8::MAX);
        assert!(b.is_locked());
    }

    #[test]
    fn constant_time_eq_flips() {
        let a = [0xa5_u8; 32];
        assert!(constant_time_eq_32(&a, &a));
        for idx in 0..32 {
            for bit in 0..8 {
                let mut b = a;
                b[idx] ^= 1 << bit;
                assert!(!constant_time_eq_32(&a, &b), "byte {idx} bit {bit}");
            }
        }
        // equal xor deltas in two bytes must not cancel
        let mut b = a;
        b[0] ^= 0x11;
        b[31] ^= 0x11;
        assert!(!constant_time_eq_32(&a, &b));
        let mut c = a;
        c[0] ^= 0x01;
        c[1] ^= 0x02;
        assert!(!constant_time_eq_32(&a, &c));
    }

    #[test]
    fn all_zero_key_detection() {
        assert!(is_all_zero_key(&[0; 32]));
        for idx in 0..32 {
            let mut k = [0_u8; 32];
            k[idx] = 1;
            assert!(!is_all_zero_key(&k));
        }
        let mut k = [0_u8; 32];
        k[0] = 0x11;
        k[1] = 0x11;
        assert!(!is_all_zero_key(&k));
    }

    const KEY: [u8; 32] = [7; 32];

    fn mint(scope: &str) -> Option<VaultCapabilityToken> {
        VaultCapabilityToken::mint(&KEY, 1000, 42, scope, &sha256(b"payload"))
    }

    #[test]
    fn token_roundtrip_and_separation() {
        let digest = sha256(b"payload");
        let t = mint("vault.read").expect("mint");
        assert_eq!(t.nonce(), 42);
        assert!(t.verify(&KEY, 1000, "vault.read", &digest));
        assert!(!t.verify(&KEY, 1001, "vault.read", &digest));
        assert!(!t.verify(&KEY, 1000, "vault.write", &digest));
        assert!(!t.verify(&KEY, 1000, "vault.read", &sha256(b"other")));
        assert!(!t.verify(&[8; 32], 1000, "vault.read", &digest));
        assert!(!t.verify(&[0; 32], 1000, "vault.read", &digest));
        // nonce is bound
        let forged = VaultCapabilityToken::from_hex(43, &t.mac_hex()).expect("hex");
        assert!(!forged.verify(&KEY, 1000, "vault.read", &digest));
        // deterministic and nonce/scope/uid distinct
        assert_eq!(mint("vault.read"), Some(t.clone()));
        assert_ne!(mint("vault.reaD"), Some(t.clone()));
        let other_nonce = VaultCapabilityToken::mint(&KEY, 1000, 43, "vault.read", &digest);
        assert_ne!(other_nonce.map(|o| o.mac_hex()), Some(t.mac_hex()));
        let other_uid = VaultCapabilityToken::mint(&KEY, 1001, 42, "vault.read", &digest);
        assert_ne!(other_uid.map(|o| o.mac_hex()), Some(t.mac_hex()));
    }

    #[test]
    fn token_matches_reference_mac() {
        let digest = sha256(b"payload");
        let mut msg = b"ddf.mcp.vault.cap.v2\0".to_vec();
        msg.extend_from_slice(&5_u32.to_be_bytes());
        msg.extend_from_slice(b"scope");
        msg.extend_from_slice(&1000_u32.to_be_bytes());
        msg.extend_from_slice(&42_u64.to_be_bytes());
        msg.extend_from_slice(&digest);
        let t = VaultCapabilityToken::mint(&KEY, 1000, 42, "scope", &digest).expect("mint");
        assert_eq!(t.mac_hex(), hex_lower(&hmac_sha256(&KEY, &msg)));
    }

    #[test]
    fn token_scope_length_prefix_blocks_extension() {
        let digest = [9_u8; 32];
        let a = VaultCapabilityToken::mint(&KEY, 1, 1, "ab", &digest).expect("a");
        // Shift bytes of the scope into the following fields: must not collide.
        let b = VaultCapabilityToken::mint(&KEY, 1, 1, "ab\0\0\0\x01", &digest).expect("b");
        assert_ne!(a.mac_hex(), b.mac_hex());
        assert!(!a.verify(&KEY, 1, "ab\0\0\0\x01", &digest));
        assert!(!b.verify(&KEY, 1, "ab", &digest));
        // Appending data to a valid MAC (length extension) invalidates it.
        let extended = format!("{}00", a.mac_hex());
        assert!(VaultCapabilityToken::from_hex(1, &extended).is_none());
    }

    #[test]
    fn token_zero_key_refused() {
        assert!(VaultCapabilityToken::mint(&[0; 32], 1, 1, "s", &[0; 32]).is_none());
        let mut almost = [0_u8; 32];
        almost[31] = 1;
        assert!(VaultCapabilityToken::mint(&almost, 1, 1, "s", &[0; 32]).is_some());
    }

    #[test]
    fn from_hex_validation() {
        let t = mint("s").expect("mint");
        let hex = t.mac_hex();
        assert_eq!(hex.len(), 64);
        assert_eq!(VaultCapabilityToken::from_hex(42, &hex), Some(t.clone()));
        assert_eq!(
            VaultCapabilityToken::from_hex(42, &hex.to_uppercase()),
            Some(t)
        );
        assert!(VaultCapabilityToken::from_hex(42, &hex[..63]).is_none());
        assert!(VaultCapabilityToken::from_hex(42, &format!("{hex}0")).is_none());
        assert!(VaultCapabilityToken::from_hex(42, "").is_none());
        let mut bad = hex.clone();
        bad.replace_range(0..1, "g");
        assert!(VaultCapabilityToken::from_hex(42, &bad).is_none());
        let mut bad = hex.clone();
        bad.replace_range(63..64, "z");
        assert!(VaultCapabilityToken::from_hex(42, &bad).is_none());
        let multibyte = format!("{}é", "a".repeat(62));
        assert_eq!(multibyte.len(), 64);
        assert!(VaultCapabilityToken::from_hex(42, &multibyte).is_none());
        let t = VaultCapabilityToken::from_hex(1, &"ff".repeat(32)).expect("ff");
        assert_eq!(t.mac_hex(), "ff".repeat(32));
        let t = VaultCapabilityToken::from_hex(1, &"0f".repeat(32)).expect("0f");
        assert_eq!(t.mac_hex(), "0f".repeat(32));
        let t = VaultCapabilityToken::from_hex(1, &"f0".repeat(32)).expect("f0");
        assert_eq!(t.mac_hex(), "f0".repeat(32));
    }

    #[test]
    fn blinding_separation() {
        let base = blind_equivalence_class_hex(&KEY, "dom", 5);
        assert_eq!(base.len(), 64);
        assert!(
            base.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_eq!(base, blind_equivalence_class_hex(&KEY, "dom", 5));
        assert_ne!(base, blind_equivalence_class_hex(&KEY, "dom", 6));
        assert_ne!(base, blind_equivalence_class_hex(&KEY, "doM", 5));
        assert_ne!(base, blind_equivalence_class_hex(&[8; 32], "dom", 5));
        assert_ne!(
            blind_equivalence_class_hex(&KEY, "a", 0),
            blind_equivalence_class_hex(&KEY, "", 0x6100_0000_0000_0000)
        );
        let mut msg = b"ddf.mcp.vault.blind.v2\0".to_vec();
        msg.extend_from_slice(&3_u32.to_be_bytes());
        msg.extend_from_slice(b"dom");
        msg.extend_from_slice(&5_u64.to_be_bytes());
        assert_eq!(base, hex_lower(&hmac_sha256(&KEY, &msg)));
    }

    #[test]
    fn nogood_fifo_wraps_at_cap() {
        let digest = |i: usize| sha256(&i.to_be_bytes());
        let mut s = BoundedNogoodSet::default();
        assert!(s.is_empty());
        assert_eq!(s.len(), 0);
        for i in 0..NOGOOD_CAP {
            assert!(s.insert_digest(digest(i)));
            assert_eq!(s.len(), i + 1);
        }
        assert!(!s.is_empty());
        assert!(!s.insert_digest(digest(0))); // duplicate does not evict
        assert_eq!(s.len(), NOGOOD_CAP);
        assert!(s.contains(&digest(0)));
        assert!(s.insert_digest(digest(NOGOOD_CAP)));
        assert_eq!(s.len(), NOGOOD_CAP);
        assert!(!s.contains(&digest(0)));
        assert!(s.contains(&digest(1)));
        assert!(s.contains(&digest(NOGOOD_CAP)));
        assert!(s.insert_digest(digest(0))); // evicted digest is new again
        assert!(!s.contains(&digest(1)));
        assert_eq!(s.len(), NOGOOD_CAP);
        assert_eq!(s.order.len(), s.members.len());
    }
}
