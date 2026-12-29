//! The project's outcome ledger (F11): what each stop decided of each unit, and each run of
//! `agent check`, kept where it outlives the session: `deep-diff-forge/ledger.jsonl` under the
//! repository's Git common directory, one JSON object a line, appended only (`O_APPEND`, under
//! `flock`, mode 0600, never through a link). A record holds outcomes, DDF's own codes, commit
//! ids, salted digests and counts: never a line of a patch, never the judge's words.
//!
//! The hooks are not a boundary: the agent runs as the user and can write the ledger as it can
//! write everything else of the repository. What the ledger gives is a record that outlives the
//! session's state, and that `agent verify-branch` reads where the agent cannot write it.

use crate::emit;
use crate::policy_record::Bound;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{Read as _, Seek as _, Write as _};
use std::path::Path;
use std::time::Duration;

/// The version of every record this build writes; a record of a higher one is a ledger of a
/// newer build, which this one keeps as it is and refuses.
pub(crate) const VERSION: u64 = 1;
/// The ledger's file in the hooks' own directory.
pub(crate) const FILE: &str = "ledger.jsonl";
/// The salt of the digests of what is not committed: 32 bytes from the system, in hex.
const SALT: &str = "ledger.salt";
/// The most of the ledger's end that a stop's append looks through for the checks since its
/// session's last stop and for a newer build's records; every reader reads the whole ledger, up to
/// [`WHOLE`], and so does an append before it adds anything ([`check`]).
const TAIL: u64 = 1 << 20;

/// What a unit of a stop is to the ledger.
#[derive(Debug, Clone)]
pub(crate) enum Name {
    /// A commit, by its id.
    Commit(String),
    /// The uncommitted (`uncommitted`) or the staged (`staged`) change of the working tree
    /// `tree`, by the SHA-256 of its patch (`None`: it was not read), salted when it is written.
    Tree {
        patch: Option<String>,
        kind: &'static str,
        tree: String,
    },
    /// What a stop said that names no single commit or tree: nothing of it was judged, or the
    /// session's commits could not be listed.
    Stop,
}

/// The seals of the verdict a unit was judged with: the digests of the policy, the patch and
/// the ranker it was sealed to, and of the verdict document. A tree's record keeps the policy's
/// and the ranker's only: the others are digests of work that is not committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seals {
    pub(crate) policy: String,
    pub(crate) patch: String,
    pub(crate) ranker: String,
    pub(crate) verdict: Option<String>,
}

/// One record of a stop: a unit with its outcome (`pass`, `fail`, `fail_stands`, `hold`,
/// `unjudged`), its reason class ([`crate::hook::reason::ReasonClass`]), and whether it
/// blocked the stop.
#[derive(Debug, Clone)]
pub(crate) struct Unit {
    pub(crate) name: Name,
    pub(crate) outcome: &'static str,
    pub(crate) class: crate::hook::reason::ReasonClass,
    pub(crate) seals: Option<Seals>,
    pub(crate) blocked: bool,
}

/// What a session is to the ledger: 16 hex digits of the SHA-256 of its id, which the name of
/// its state file begins with.
fn session_key(session: &str) -> String {
    crate::hook::short_id(&deep_diff_forge_core::sha256_hex(session.as_bytes()), 16)
}

/// Append one record per unit of a stop of `session` to the ledger in `own` (the hooks' own
/// directory, which the caller has made). Each carries the runs of `agent check --session` for
/// this session recorded since its last stop record, and `snapshot`: the digest of what the stop
/// took the project's accepted policy from ([`snapshot_sha256`], member
/// `policy_snapshot_sha256`). `wait` bounds the wait for the ledger's lock.
pub(crate) fn append_stop(
    own: &Path,
    session: &str,
    units: &[Unit],
    snapshot: &str,
    held: Option<&crate::policy_record::ProjectLock>,
    wait: Duration,
) -> Result<(), String> {
    let key = session_key(session);
    let salt = if units
        .iter()
        .any(|unit| matches!(unit.name, Name::Tree { patch: Some(_), .. }))
    {
        Some(salt(own)?)
    } else {
        None
    };
    append(own, held, wait, |bytes| {
        let checks = checks_since(&tail_of(bytes), &key);
        units
            .iter()
            .map(|unit| {
                let (name, worktree) = match &unit.name {
                    Name::Commit(id) => (format!("commit:{id}"), Value::Null),
                    Name::Tree { patch, kind, tree } => {
                        let digest = match (patch, &salt) {
                            (Some(patch), Some(salt)) => salted(salt, patch),
                            _ => "unread".to_owned(),
                        };
                        (format!("tree:{digest}:{kind}"), json!(tree))
                    }
                    Name::Stop => ("stop".to_owned(), Value::Null),
                };
                let tree = matches!(unit.name, Name::Tree { .. });
                let seals = unit.seals.as_ref().map_or(Value::Null, |s| {
                    json!({
                        "policy_sha256": s.policy,
                        "ranker_sha256": s.ranker,
                        "patch_sha256": if tree { Value::Null } else { json!(s.patch) },
                        "verdict_sha256": if tree { Value::Null } else { json!(s.verdict) },
                    })
                });
                json!({
                    "v": VERSION, "kind": "stop", "session": key, "worktree": worktree,
                    "unit": name, "outcome": unit.outcome, "class": unit.class.as_str(),
                    "blocked_turns": u8::from(unit.blocked),
                    "agent_checks": {"runs": checks.0, "failed": checks.1},
                    "ignored_elsewhere": null, "seals": seals,
                    "policy_snapshot_sha256": snapshot,
                })
            })
            .collect()
    })
}

/// Append the record of one run of `agent check --session` that judged `units` units, `failed`
/// of them not a pass. Where the ledger is missing beside a policy record that names its history no
/// other is begun ([`History::Missing`]).
pub(crate) fn append_check(
    own: &Path,
    session: &str,
    units: usize,
    failed: usize,
    held: Option<&crate::policy_record::ProjectLock>,
    wait: Duration,
) -> Result<(), String> {
    append(own, held, wait, |_| {
        vec![json!({
            "v": VERSION, "kind": "check", "session": session_key(session),
            "units": units, "failed": failed,
        })]
    })
}

/// The runs of `agent check` for the session `key` (and how many had a unit that did not pass)
/// recorded in `tail` after the session's last stop record.
fn checks_since(tail: &[Value], key: &str) -> (usize, usize) {
    let of = |record: &Value, kind: &str| record["kind"] == kind && record["session"] == key;
    let from = tail
        .iter()
        .rposition(|record| of(record, "stop"))
        .map_or(0, |at| at + 1);
    let checks = tail.iter().skip(from).filter(|record| of(record, "check"));
    let failed = checks
        .clone()
        .filter(|record| record["failed"] != 0)
        .count();
    (checks.count(), failed)
}

/// `salt` and `digest` as a stop records an uncommitted patch: 32 hex digits.
fn salted(salt: &str, digest: &str) -> String {
    crate::hook::short_id(
        &deep_diff_forge_core::sha256_hex(format!("{salt}\0tree\0{digest}").as_bytes()),
        32,
    )
}

/// Open the ledger in `own` for appending, take its lock, give `records` its bytes and append what it
/// returns, in one write. A ledger that is not whole ([`check`]: damage, a record of a newer build,
/// more than [`WHOLE`]) is kept as it is: no byte is added to it, whatever the record says (package
/// NOANS of 0.11.2, register KI-489; Vesper's answer 30, point 6).
///
/// Where there is no ledger one is begun only with the project lock (`held`), under which alone the
/// policy record is bound: so what [`not_begun_anew`] was told before the file was made still holds
/// when it is written, and no empty ledger is left by a refusal.
fn append(
    own: &Path,
    held: Option<&crate::policy_record::ProjectLock>,
    wait: Duration,
    records: impl FnOnce(&[u8]) -> Vec<Value>,
) -> Result<(), String> {
    append_or(own, held, wait, |bytes| Ok(records(bytes)))
}

/// [`append`] of what `records` answers, or of nothing where that refuses, with its words.
///
/// What is written is given to the disk and read back under the same lock: the old bytes must stand
/// unchanged, with exactly the new records after them. `Err` otherwise: such an append is not known to
/// have been made, whatever stands there (Vesper's answer 33, points 5 and 9).
#[expect(
    clippy::disallowed_methods,
    reason = "the ledger door: a hook waits a bounded time, in short sleeps, for another writer of the ledger"
)]
fn append_or(
    own: &Path,
    held: Option<&crate::policy_record::ProjectLock>,
    wait: Duration,
    records: impl FnOnce(&[u8]) -> Result<Vec<Value>, String>,
) -> Result<(), String> {
    use nix::fcntl::{Flock, FlockArg};
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = own.join(FILE);
    let bound = crate::policy_record::bound(own);
    // (made only where the look above it found none and none is missing: one that goes away between
    // the two is not made anew as an empty one)
    let none = absent(own);
    if none {
        not_begun_anew(&bound, None)?;
        if held.is_none() {
            return Err(
                "there is none, and the project's lock was not had, so none was begun".to_owned(),
            );
        }
    }
    if none {
        writing();
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(none)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)
        .map_err(|e| format!("it could not be opened: {e}"))?;
    if !file.metadata().is_ok_and(|found| found.is_file()) {
        return Err("it is not a regular file".to_owned());
    }
    let mut waited = Duration::ZERO;
    let mut file = file;
    let mut lock = loop {
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(lock) => break lock,
            Err((back, nix::errno::Errno::EWOULDBLOCK)) if waited < wait => {
                file = back;
                std::thread::sleep(Duration::from_millis(10));
                waited += Duration::from_millis(10);
            }
            Err((_, nix::errno::Errno::EWOULDBLOCK)) => {
                return Err("another hook held its lock".to_owned());
            }
            Err((_, errno)) => return Err(format!("its lock could not be taken: {errno}")),
        }
    };
    // (what was opened can have lost the name while its lock was waited for: a record written there
    // would be in no ledger, and the caller would take it for kept)
    if !has_the_name(&lock, &path) {
        return Err(
            "it was taken away or replaced while its lock was waited for, so nothing was written to it"
                .to_owned(),
        );
    }
    let handle: &mut std::fs::File = &mut lock;
    let mut bytes = Vec::new();
    handle
        .seek(std::io::SeekFrom::Start(0))
        .and_then(|_| std::io::Read::take(&mut *handle, WHOLE + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("it could not be read: {e}"))?;
    if let Some(newer) =
        (tail_of(&bytes).iter()).find_map(|r| r["v"].as_u64().filter(|v| *v > VERSION))
    {
        return Err(format!(
            "it holds records of a newer build (v{newer}; this one writes v{VERSION}), so nothing was written to it"
        ));
    }
    check(&bytes, &shown(own)).map_err(|why| format!("{why}, so nothing was written to it"))?;
    not_begun_anew(&bound, Some(&bytes))?;
    let mut out = String::new();
    if bytes.last().is_some_and(|last| *last != b'\n') {
        out.push('\n');
    }
    let new = records(&bytes)?;
    if new.is_empty() {
        return Ok(());
    }
    for record in new {
        out.push_str(&record.to_string());
        out.push('\n');
    }
    writing();
    handle
        .write_all(out.as_bytes())
        .map_err(|e| format!("it could not be written: {e}"))?;
    let not = |why: &dyn std::fmt::Display| {
        format!("what was written to it could not be confirmed: {why}")
    };
    handle.sync_all().map_err(|e| not(&e))?;
    if none {
        crate::hook_run::sync_directory_at(own).map_err(|e| not(&e))?;
    }
    let mut now = Vec::new();
    handle
        .seek(std::io::SeekFrom::Start(0))
        .and_then(|_| std::io::Read::take(&mut *handle, WHOLE + 1).read_to_end(&mut now))
        .map_err(|e| not(&e))?;
    let (old, added) = now.split_at_checked(bytes.len()).unwrap_or((&now, &[]));
    if old != bytes || added != out.as_bytes() || !has_the_name(&lock, &path) {
        return Err(not(&"other bytes stand there"));
    }
    check(&now, &shown(own)).map_err(|why| not(&why))
}

/// Whether `file` is what stands at `path` now, and not something that stood there before.
fn has_the_name(file: &std::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (file.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(open), Ok(named)) => (open.dev(), open.ino()) == (named.dev(), named.ino()),
        _ => false,
    }
}

/// The records at the end of the ledger's `bytes`, in the last [`TAIL`] of them.
fn tail_of(bytes: &[u8]) -> Vec<Value> {
    let from = bytes
        .len()
        .saturating_sub(usize::try_from(TAIL).unwrap_or(usize::MAX));
    let text = String::from_utf8_lossy(bytes.split_at(from).1);
    // a cut at the start of what is looked at leaves a part of a line: it is not a record
    let whole = if from > 0 {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    whole.lines().filter_map(record).collect()
}

/// The most commits a `baseline` record lists; a project that names more has none, and its
/// stops judge the commits of a session as before the frontier (F13.b).
pub(crate) const BASELINE_TIPS: usize = 100_000;

/// What was already there when a session of the project first found it (F13.b): every commit
/// the repository named then (its refs, each working tree's `HEAD`, the reflogs), and the commit
/// `HEAD` named (`None`: none yet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Baseline {
    pub(crate) tips: Vec<String>,
    pub(crate) head: Option<String>,
}

/// What a stop reads of the ledger (F13.b): the project's baseline, the commits a stop record
/// gave a verdict (`pass`, `fail`, `fail_stands`, `hold`). The `start` records are read by
/// [`start_within`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Frontier {
    pub(crate) baseline: Option<Baseline>,
    pub(crate) judged: std::collections::BTreeSet<String>,
    /// The commits a stop record failed or held (`fail`, `fail_stands`, `hold`): each is out of
    /// the frontier whatever its seals.
    pub(crate) held: std::collections::BTreeSet<String>,
    /// The commits a stop record passed, each with the policy digest of every such record
    /// (`None`: a record with no seals, which a stop writes for a commit that changes nothing,
    /// so that no policy judges it).
    pub(crate) passes: std::collections::BTreeMap<String, Vec<Option<String>>>,
    /// The commits whose last stop record says they wait for their turn (`unjudged`,
    /// `time.not_asked`): a stop does not record them again while they still wait (release
    /// 0.11.1, ruling 10: one record a waiting commit at every stop could grow the ledger past
    /// what its readers read).
    pub(crate) waiting: std::collections::BTreeSet<String>,
    /// A session's start is recorded, whatever its base.
    pub(crate) started: bool,
    /// Why the ledger could not be read, where it could not: nothing above is known then, and a
    /// stop says that it cannot list the project's commits. [`frontier`] never gives it.
    pub(crate) unread: Option<String>,
}

impl Frontier {
    /// Release 0.11.1 (R10): a commit that only a `pass` record took out of the frontier stays
    /// out only when one of its pass records is sealed to a policy digest of `accepted`, the
    /// digests that were the project's accepted policy, or has no seals. A pass of 0.11.0 sealed
    /// to a policy a left commit wrote (the hole of 0.11.0's stated limit) puts its commit back,
    /// to be judged again; its new record is the worse one `agent verify-branch` takes. A stop
    /// with no accepted policy does not call this: every pass counts, as in 0.11.0.
    pub(crate) fn passes_sealed_to(&mut self, accepted: &std::collections::BTreeSet<String>) {
        for (id, seals) in &self.passes {
            let counts = seals
                .iter()
                .any(|seal| seal.as_ref().is_none_or(|policy| accepted.contains(policy)));
            if !counts && !self.held.contains(id) {
                self.judged.remove(id);
            }
        }
    }
}

/// The digest of what a stop took the project's accepted policy from (rulings 2 and 4 of release
/// 0.11.1): the first whole `baseline` record (its `head` and its `tips_sha256`) and the accepted
/// policy's digest, each `none` when there is none. Every stop record carries it
/// (`policy_snapshot_sha256`), so that a record says what it was judged by; comparing it again
/// under the project's lock before the append is the next package's (L1c), which adds the
/// acceptances to what it covers.
pub(crate) fn snapshot_sha256(baseline: Option<&Baseline>, accepted: Option<&str>) -> String {
    snapshot_sha256_of(baseline, None, &[], accepted)
}

/// [`snapshot_sha256`] over the whole snapshot of release 0.11.1's package L1c (ruling 4): the
/// baseline record's identity, the policy name the project's policy record binds (`None`: no
/// binding), the acceptances that applied, in order (each as the policy record holds it: its
/// name, its `from`, its `to` and its commit), and the accepted digest. Without a binding and an
/// acceptance it is [`snapshot_sha256`]'s digest.
pub(crate) fn snapshot_sha256_of(
    baseline: Option<&Baseline>,
    bound: Option<&str>,
    applied: &[crate::policy_record::Acceptance],
    accepted: Option<&str>,
) -> String {
    let baseline = baseline.map_or_else(
        || "none".to_owned(),
        |b| {
            format!(
                "{} {}",
                b.head.as_deref().unwrap_or("null"),
                tips_sha256(&b.tips)
            )
        },
    );
    let mut text = format!(
        "deep-diff-forge.policy-snapshot.v1\nbaseline {baseline}\naccepted {}\n",
        accepted.unwrap_or("none")
    );
    if let Some(bound) = bound {
        // (a name holds no control character: the policy record's reader refuses one)
        let _ = writeln!(text, "bound {bound}");
    }
    for acceptance in applied {
        let _ = writeln!(
            text,
            "applied {} {} {} {}",
            acceptance.commit,
            acceptance.from.as_deref().unwrap_or("none"),
            acceptance.to,
            acceptance.policy
        );
    }
    deep_diff_forge_core::sha256_hex(text.as_bytes())
}

/// The first `baseline` record of the ledger in `own`, as [`frontier`] takes it, and with an error
/// exactly where [`frontier`] has one: the ledger must be whole ([`sound_bytes`]). What a stop
/// compares again under the project lock before its append (ruling 4). `Ok(None)` when there is no
/// ledger or no baseline in it.
pub(crate) fn first_baseline(own: &Path) -> Result<Option<Baseline>, String> {
    Ok(sound_bytes(own)?.as_deref().and_then(baseline_in))
}

/// The first `baseline` record in the ledger's `bytes`.
fn baseline_in(bytes: &[u8]) -> Option<Baseline> {
    let text = std::str::from_utf8(bytes).ok()?;
    (text.lines().filter_map(record))
        .filter(|r| r["v"] == VERSION && r["kind"] == "baseline")
        .find_map(|r| baseline_of(&r))
}

/// The SHA-256 of `tips` one a line, as a `baseline` record names them.
pub(crate) fn tips_sha256(tips: &[String]) -> String {
    let text = tips.iter().fold(String::new(), |mut text, tip| {
        text.push_str(tip);
        text.push('\n');
        text
    });
    deep_diff_forge_core::sha256_hex(text.as_bytes())
}

/// A commit id as Git writes one: 40 or 64 lowercase hex digits.
fn is_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The baseline a `baseline` record states, when it is whole: its commits are ids, as many as
/// it counts and with the digest it names, and its `head` is an id or null.
fn baseline_of(record: &Value) -> Option<Baseline> {
    let tips: Vec<String> = record["tips"]
        .as_array()?
        .iter()
        .map(|tip| tip.as_str().filter(|t| is_commit_id(t)).map(str::to_owned))
        .collect::<Option<_>>()?;
    let counted = record["tips_count"].as_u64()? == u64::try_from(tips.len()).ok()?;
    let sealed = record["tips_sha256"] == tips_sha256(&tips).as_str();
    let head = match &record["head"] {
        Value::Null => None,
        head => Some(head.as_str().filter(|h| is_commit_id(h))?.to_owned()),
    };
    (counted && sealed && tips.len() <= BASELINE_TIPS).then_some(Baseline { tips, head })
}

/// What the ledger in `own` gives a stop ([`Frontier`]); an empty one when there is no ledger. The
/// first `baseline` record is the project's. `Err`: the ledger is not whole ([`sound_bytes`]). A line
/// that is not a record was passed over until 0.11.2, on the ground that it could only have a commit
/// judged again; but it can be the baseline, for which a stop then made another of what was there by
/// then, or the newest start (package NOANS, register KI-489; Vesper's answer 29, point 6).
pub(crate) fn frontier(own: &Path) -> Result<Frontier, String> {
    let mut out = Frontier::default();
    let Some(bytes) = sound_bytes(own)? else {
        return Ok(out);
    };
    let text = String::from_utf8_lossy(&bytes);
    for record in text.lines().filter_map(record) {
        match record["kind"].as_str() {
            Some("baseline") if out.baseline.is_none() => out.baseline = baseline_of(&record),
            Some("start") => out.started = true,
            Some("stop")
                if record["outcome"] == "unjudged"
                    && record["unit"]
                        .as_str()
                        .and_then(|unit| unit.strip_prefix("commit:"))
                        .is_some_and(is_commit_id) =>
            {
                let id = record["unit"]
                    .as_str()
                    .and_then(|unit| unit.strip_prefix("commit:"))
                    .unwrap_or_default()
                    .to_owned();
                if record["class"] == "time.not_asked" {
                    out.waiting.insert(id);
                } else {
                    out.waiting.remove(&id);
                }
            }
            Some("stop")
                if matches!(
                    record["outcome"].as_str(),
                    Some("pass" | "fail" | "fail_stands" | "hold")
                ) =>
            {
                if let Some(id) = record["unit"]
                    .as_str()
                    .and_then(|unit| unit.strip_prefix("commit:"))
                    .filter(|id| is_commit_id(id))
                {
                    out.waiting.remove(id);
                    out.judged.insert(id.to_owned());
                    if record["outcome"] == "pass" {
                        let sealed = record["seals"]["policy_sha256"].as_str();
                        (out.passes.entry(id.to_owned()).or_default())
                            .push(sealed.map(str::to_owned));
                    } else {
                        out.held.insert(id.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// What the ledger in `own` is at this moment, in its actual bytes; `None` where there is none.
pub(crate) fn bytes_now(own: &Path) -> Result<Option<Extent>, String> {
    match std::fs::symlink_metadata(own) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("its directory could not be read: {e}")),
        Ok(found) if !found.file_type().is_dir() => {
            return Err(crate::hook_run::not_own_words(own));
        }
        Ok(_) => {}
    }
    Ok(whole_bytes(own)?.as_deref().map(Extent::of))
}

/// The commits that the starts of the session `session` in the working tree `worktree` began from, by
/// the whole ledger in `own`: within its first `within` bytes, and after them (all are within where that
/// is `None`). Each is named once. `Err` where the ledger is not whole: no start is then known not to be
/// there (package NOANS of 0.11.2, register KI-499).
pub(crate) fn own_starts(
    own: &Path,
    session: &str,
    worktree: &str,
    within: Option<u64>,
) -> Result<(Vec<String>, Vec<String>), String> {
    let bytes = sound_bytes(own)?.unwrap_or_default();
    let key = session_key(session);
    let (mut first, mut after): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let mut at = 0_u64;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        let inside = within.is_none_or(|within| at < within);
        at += line.len() as u64;
        let line = std::str::from_utf8(line).ok().map(str::trim_end);
        let Some(record) = line
            .and_then(record)
            .filter(|r| is_start(r, &key, worktree))
        else {
            continue;
        };
        let base = record["base"].as_str().unwrap_or_default().to_owned();
        let named = if inside { &mut first } else { &mut after };
        if !named.contains(&base) {
            named.push(base);
        }
    }
    Ok((first, after))
}

/// The commit that the ledger in `own` says the session `key`, as records name it, began from in the
/// working tree `worktree`; `None` where it names none or more than one, or is not whole.
pub(crate) fn start_of(own: &Path, key: &str, worktree: &str) -> Option<String> {
    let bytes = sound_bytes(own).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?;
    let mut bases = (text.lines().filter_map(record))
        .filter(|record| is_start(record, key, worktree))
        .filter_map(|record| record["base"].as_str().map(str::to_owned));
    let one = bases.next()?;
    bases.all(|other| other == one).then_some(one)
}

/// Whether `record` is a start of the session `key` in the tree `worktree`.
fn is_start(record: &Value, key: &str, worktree: &str) -> bool {
    record["kind"] == "start" && record["session"] == key && record["worktree"] == worktree
}

/// A start whose record is to stand in the ledger, once ([`begin`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Begin<'a> {
    /// Its session, as records name it, and its working tree.
    pub(crate) key: &'a str,
    pub(crate) worktree: &'a str,
    /// The commit it began from; `None` where there was none, of which no record is written.
    pub(crate) base: Option<&'a str>,
    /// The project's first record, where the ledger has none.
    pub(crate) baseline: Option<&'a Baseline>,
    /// Whether the start is written also where the ledger has no first record and none is proposed:
    /// the commits that were there were all listed, and are more than such a record names.
    pub(crate) alone: bool,
    /// What the ledger was as the start was published (`None`: not known).
    pub(crate) before: Option<&'a Extent>,
    /// The starts, by session and tree, that were not confirmed as it was published, and those
    /// published since: a record of one of them after `before` is explained.
    pub(crate) explained: &'a [(&'a str, &'a str)],
}

/// Have the ledger in `own` hold the start `begin` once, with the project's first record before it where
/// it has none and one is proposed: what stands there already is not written again. `Ok(true)` where
/// this call wrote the first record. `Err` where it cannot be told or confirmed, or where the ledger
/// says something else since the start was published: nothing is settled by taking either. Where the
/// ledger has no first record and none is proposed nothing is written, but for a start that may stand
/// `alone`.
pub(crate) fn begin(
    own: &Path,
    begin: &Begin<'_>,
    held: Option<&crate::policy_record::ProjectLock>,
    wait: Duration,
) -> Result<bool, String> {
    let mut first = false;
    append_or(own, held, wait, |bytes| {
        let recorded = baseline_in(bytes).is_some();
        if !recorded && begin.baseline.is_none() && !begin.alone {
            return Err(NO_FIRST.to_owned());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| "it is not text".to_owned())?;
        let mut there = false;
        for record in (text.lines().filter_map(record))
            .filter(|record| is_start(record, begin.key, begin.worktree))
        {
            if record["base"].as_str() != begin.base {
                return Err(
                    "it names another commit that this session began from in this working tree"
                        .to_owned(),
                );
            }
            there = true;
        }
        let since = since(bytes, begin.before)?;
        let since = || since.lines().filter_map(record);
        if (!there && begin.base.is_some())
            && let Some(other) = since().find(|record| {
                let key = record["session"].as_str().unwrap_or_default();
                record["kind"] == "start"
                    && record["worktree"] == begin.worktree
                    && !begin.explained.contains(&(key, begin.worktree))
            })
        {
            return Err(format!(
                "it holds a start of this working tree by the session {} that nothing explains, made since this one began and before this one was recorded",
                other["session"].as_str().unwrap_or_default()
            ));
        }
        let installed = (since().filter(|record| record["kind"] == "baseline"))
            .find_map(|record| baseline_of(&record));
        if let (false, Some(now), Some(ours)) = (there, &installed, begin.baseline)
            && begin.explained.is_empty()
            && (now.head != ours.head || now.tips != ours.tips)
        {
            return Err("it has another first record than the one this start proposed, and nothing explains it".to_owned());
        }
        let mut out = Vec::new();
        if let Some(baseline) = begin.baseline.filter(|_| !recorded) {
            first = true;
            out.push(baseline_value(baseline));
        }
        if let Some(base) = begin.base.filter(|_| !there) {
            out.push(json!({
                "v": VERSION, "kind": "start", "session": begin.key, "worktree": begin.worktree,
                "base": base,
            }));
        }
        Ok(out)
    })?;
    Ok(first)
}

/// Why a start is not written to a ledger with no first record of the project where it proposes none.
const NO_FIRST: &str = "it has no first record of this project, and the commits that were there when this start, or one before it, began could not all be listed";

/// The part of the ledger's `bytes` after `before`, which must stand there unchanged. Nothing where
/// `before` is not known, and nothing where it was damaged then and the ledger is whole now, with what
/// was sound of it unchanged: what stands in the place of the damage was there before, and nothing was
/// added to a damaged ledger.
fn since<'a>(bytes: &'a [u8], before: Option<&Extent>) -> Result<&'a str, String> {
    let Some(before) = before else {
        return Ok("");
    };
    let stands = |count: u64, sha256: &str| {
        let (first, rest) = bytes.split_at_checked(usize::try_from(count).ok()?)?;
        let ends = first.last().is_none_or(|last| *last == b'\n')
            || rest.first().is_none_or(|next| *next == b'\n');
        (ends && deep_diff_forge_core::sha256_hex(first) == sha256).then_some(rest)
    };
    let damaged = before.sound_bytes != before.bytes;
    let rest = match stands(before.bytes, &before.sha256) {
        Some(rest) => rest,
        None if damaged && stands(before.sound_bytes, &before.sound_sha256).is_some() => &[],
        None => return Err("it no longer begins with what it held as this start began".to_owned()),
    };
    std::str::from_utf8(rest).map_err(|_| "it is not text".to_owned())
}

/// Whether the ledger in `own` names a start in the working tree `worktree` of a session other than
/// `session` that stands after its first `from` bytes and within its first `to`.
pub(crate) fn start_between(
    own: &Path,
    session: &str,
    worktree: &str,
    (from, to): (u64, u64),
) -> Result<bool, String> {
    let bytes = sound_bytes(own)?.unwrap_or_default();
    let key = session_key(session);
    let mut at = 0_u64;
    Ok(bytes.split_inclusive(|byte| *byte == b'\n').any(|line| {
        let here = at;
        at += line.len() as u64;
        let line = std::str::from_utf8(line).ok().map(str::trim_end);
        (from..to).contains(&here)
            && line.and_then(record).is_some_and(|record| {
                record["kind"] == "start"
                    && record["worktree"] == worktree
                    && record["session"] != key.as_str()
            })
    }))
}

/// The record of the project's first record `baseline`.
fn baseline_value(baseline: &Baseline) -> Value {
    json!({
        "v": VERSION, "kind": "baseline", "head": baseline.head,
        "tips_count": baseline.tips.len(), "tips_sha256": tips_sha256(&baseline.tips),
        "tips": baseline.tips,
    })
}

/// How far the ledger went at a moment, and what stood in it then: what a resumption that is pending
/// is measured by, whatever is appended after (package RBASE of 0.11.2, register KI-487; Vesper's
/// answer 33, point 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Extent {
    /// All of its bytes, a last line without its newline included; 0 also where there was none.
    pub(crate) bytes: u64,
    /// The SHA-256 of those bytes.
    pub(crate) sha256: String,
    /// The bytes before the first line that is no record of this build ([`known`]); all of them
    /// where every line is one.
    pub(crate) sound_bytes: u64,
    /// The SHA-256 of those.
    pub(crate) sound_sha256: String,
}

impl Extent {
    /// The extent of no ledger, and of an empty one.
    pub(crate) fn empty() -> Self {
        Self::of(b"")
    }

    fn of(bytes: &[u8]) -> Self {
        let mut sound = 0;
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            let whole = std::str::from_utf8(line).is_ok_and(|line| {
                let line = line.trim_end_matches(['\n', '\r']);
                line.is_empty() || known(line).is_some()
            });
            if !whole {
                break;
            }
            sound += line.len();
        }
        let sha256 = deep_diff_forge_core::sha256_hex(bytes);
        let sound_sha256 = if sound == bytes.len() {
            sha256.clone()
        } else {
            deep_diff_forge_core::sha256_hex(bytes.split_at(sound).0)
        };
        Self {
            bytes: bytes.len() as u64,
            sha256,
            sound_bytes: sound as u64,
            sound_sha256,
        }
    }
}

/// Why the last start within an [`Extent`] is not known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartUnknown {
    /// The ledger cannot be read now, or not under its lock.
    Unreadable(String),
    /// The ledger does not begin with what the extent holds: replaced, cut or removed.
    Changed,
    /// The extent holds, or held, damage that may be that start. Taking the damage out does not tell
    /// what it was, so this stays however whole the ledger is since.
    Hidden,
}

/// The extent of the ledger in `own` now, for a resumption that begins: read whole under its lock
/// ([`whole_bytes`]). `Err` where that is not had: what is read beside a writer is no one moment's
/// ledger. `Err` too where the policy record cannot be read, or names a history that the ledger does
/// not begin with, or holds no whole binding where the ledger has no first record: a ledger that is
/// missing or empty then is an unavailable history, and not one with no start in it (register KI-506
/// and KI-495; Vesper's answers 49, point 2, 50, 53, B, and 54). One that is missing with no
/// policy record is empty. A damaged one keeps its extent, which says so ([`StartUnknown::Hidden`]).
///
/// That an extent was had says nothing of the project's history now ([`history`]).
pub(crate) fn extent(own: &Path) -> Result<Extent, String> {
    extent_by(own, || whole_bytes(own))
}

/// [`extent`] of the bytes that `read` gives: asked for once, after the policy record, and both what
/// is refused and what is returned are of those bytes.
fn extent_by(
    own: &Path,
    mut read: impl FnMut() -> Result<Option<Vec<u8>>, String>,
) -> Result<Extent, String> {
    // (the policy record first, as in [`history`])
    let bound = crate::policy_record::bound(own)?;
    let bytes = read()?;
    let extent = (bytes.as_deref()).map_or_else(Extent::empty, Extent::of);
    let damaged = extent.sound_bytes != extent.bytes;
    // (what stands before any damage is what the ledger begins with, whatever the damage was)
    let sound = usize::try_from(extent.sound_bytes).unwrap_or(usize::MAX);
    let first = bytes
        .as_deref()
        .map(|bytes| bytes.get(..sound).unwrap_or(bytes));
    match held(first, bound) {
        History::Usable => Ok(extent),
        History::NoFirstRecord(_) | History::Unknown(_) if damaged => Ok(extent),
        _ => Err("the ledger does not hold the history the policy record names".to_owned()),
    }
}

/// The commit the last session of the working tree `worktree` other than `session` began from, by
/// the last `start` record of that tree within `extent` that is not `session`'s; `Ok(None)` where
/// the extent is whole and holds no such record. What was appended after the extent is not asked:
/// a session that began since is not the one this resumption goes on with.
///
/// The ledger must still begin with the extent, byte for byte. Where the extent held damage that is
/// gone, what is left cannot show that the damage was no later start of the tree (one under a
/// stricter policy, say, behind an older loose one), and nothing is taken from it
/// ([`StartUnknown::Hidden`]).
///
/// `Err` is no answer ([`StartUnknown`]), and never "there is none": [`frontier`] passes a damaged
/// line over, which can only have a commit judged again; here it would have a session take an older
/// base, or `HEAD`, for the one that line may name. Damage older than the record found, in an extent
/// that stands unchanged, cannot hide a later one.
pub(crate) fn start_within(
    own: &Path,
    session: &str,
    worktree: &str,
    extent: &Extent,
) -> Result<Option<String>, StartUnknown> {
    let bytes = whole_bytes(own)
        .map_err(StartUnknown::Unreadable)?
        .unwrap_or_default();
    // the first `count` bytes, when they are those of `sha256` and end where a line does
    let prefix = |count: u64, sha256: &str| {
        let count = usize::try_from(count).ok()?;
        let (first, rest) = bytes.split_at_checked(count)?;
        let ends = first.last().is_none_or(|last| *last == b'\n')
            || rest.first().is_none_or(|next| *next == b'\n');
        (ends && deep_diff_forge_core::sha256_hex(first) == sha256).then_some(first)
    };
    if let Some(within) = prefix(extent.bytes, &extent.sha256) {
        return last_start(within, &session_key(session), worktree)
            .map_err(|Damaged| StartUnknown::Hidden);
    }
    let was_damaged = extent.sound_bytes != extent.bytes;
    if was_damaged && prefix(extent.sound_bytes, &extent.sound_sha256).is_some() {
        return Err(StartUnknown::Hidden);
    }
    Err(StartUnknown::Changed)
}

/// One line of the ledger as a record this build can tell is, or is not, a `start`: `None` for what
/// is not a record, one of another version, one of a kind it does not know and a `start` that is
/// not whole.
fn known(line: &str) -> Option<Value> {
    record(line).filter(|r| r["v"] == VERSION).filter(|r| {
        matches!(
            r["kind"].as_str(),
            Some("stop" | "check" | "baseline" | "clearance")
        ) || (r["kind"] == "start" && is_whole_record(r))
    })
}

/// Bytes that are not text, or a line that is not [`known`], stand where a start may.
struct Damaged;

/// The base of the last `start` record in `bytes` of the tree `worktree` that is not of the session
/// `key`, read from the end; `Ok(None)` where there is none. `Err`: they are not text, or a line met
/// before such a record is not [`known`].
fn last_start(bytes: &[u8], key: &str, worktree: &str) -> Result<Option<String>, Damaged> {
    let text = std::str::from_utf8(bytes).map_err(|_| Damaged)?;
    for line in text.lines().rev().filter(|line| !line.is_empty()) {
        let record = known(line).ok_or(Damaged)?;
        if record["kind"] == "start" && record["worktree"] == worktree && record["session"] != key {
            return Ok(record["base"].as_str().map(str::to_owned));
        }
    }
    Ok(None)
}

/// Write the project's baseline when the ledger in `own` has none: at a stop whose session
/// began before the ledger had one. Never in the place of a history that the policy record names
/// ([`History`]). `Ok(true)` when written.
pub(crate) fn append_baseline(
    own: &Path,
    baseline: &Baseline,
    held: Option<&crate::policy_record::ProjectLock>,
    wait: Duration,
) -> Result<bool, String> {
    if first_baseline(own)?.is_some() || baseline.tips.len() > BASELINE_TIPS {
        return Ok(false);
    }
    let mut written = false;
    append(own, held, wait, |bytes| {
        written = baseline_in(bytes).is_none();
        written
            .then(|| baseline_value(baseline))
            .into_iter()
            .collect()
    })?;
    Ok(written)
}

/// What the ledger in `own` is to a session that begins ([`history`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum History {
    /// The project's history is there and whole, or the project has none yet.
    Usable,
    /// There is no ledger, and the project's policy record, which is made beside a ledger's first
    /// record, names one.
    Missing,
    /// The ledger is whole and has no first record, and the policy record names one.
    NoFirstRecord(crate::policy_record::Binding),
    /// The ledger is whole and its first record is not the one the policy record names.
    OtherFirstRecord(crate::policy_record::Binding, Baseline),
    /// There is no ledger, or a whole one with no first record, and the policy record is there and holds
    /// no whole binding ([`crate::policy_record::Bound::Unknown`]) or cannot be read, for this reason:
    /// that there was a history is not disproved, and which one it was is not known.
    Unknown(Option<String>),
    /// The ledger is there and cannot be used as it stands, for this reason; and whether the policy
    /// record is there: this is then not known to hold the history that it was made beside.
    Damaged(String, bool),
    /// The ledger has its first record, and the policy record is there and cannot be read, for this
    /// reason: the accepted policy is not known.
    RecordUnread(String),
}

/// Whether what the project's records in `own` say of its history can be used, for a session that
/// begins: a ledger that is not there is "no history yet" only where the policy record names none
/// (Vesper's answer 33, point 8).
pub(crate) fn history(own: &Path) -> History {
    match std::fs::symlink_metadata(own) {
        Ok(found) if found.file_type().is_dir() => {}
        Ok(_) => return History::Damaged(crate::hook_run::not_own_words(own), false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return History::Usable,
        Err(e) => return History::Damaged(format!("its directory could not be read: {e}"), false),
    }
    // (the policy record first: it is made after the ledger's first record, so one that is there
    // now says that record was written, whatever another session's start writes meanwhile)
    let bound = crate::policy_record::bound(own);
    let bytes = match sound_bytes(own) {
        Ok(bytes) => bytes,
        Err(why) => {
            return History::Damaged(why, bound != Ok(Bound::Nothing));
        }
    };
    match bound {
        Ok(bound) => held(bytes.as_deref(), bound),
        Err(why) if bytes.as_deref().and_then(baseline_in).is_none() => History::Unknown(Some(why)),
        Err(why) => History::RecordUnread(why),
    }
}

/// [`history`] of a whole ledger's `bytes` (`None`: there is none) beside what the policy record
/// says. A record with no whole binding is bound beside a first record that is there, and only there: a
/// first binding that a crash cut, or kept from being written, is no reason to take no history for one.
fn held(bytes: Option<&[u8]>, bound: Bound) -> History {
    match (bytes, bound) {
        (_, Bound::Nothing) => History::Usable,
        (None, Bound::To(_)) => History::Missing,
        (Some(bytes), Bound::To(binding)) => match baseline_in(bytes) {
            None => History::NoFirstRecord(binding),
            Some(now) if !named_by(&binding, &now) => History::OtherFirstRecord(binding, now),
            Some(_) => History::Usable,
        },
        (bytes, Bound::Unknown) => match bytes.and_then(baseline_in) {
            None => History::Unknown(None),
            Some(_) => History::Usable,
        },
    }
}

/// Whether `baseline` is the first record the policy record's `binding` was made beside.
pub(crate) fn named_by(binding: &crate::policy_record::Binding, baseline: &Baseline) -> bool {
    binding.baseline_head == baseline.head
        && binding.baseline_tips_sha256 == tips_sha256(&baseline.tips)
}

/// Set before the first write of this process to a project's ledger or policy record, whatever becomes
/// of that write.
static WRITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A write to one of the project's records begins.
pub(crate) fn writing() {
    WRITING.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether this process, which is one hook, can have written to a project's records. Only `false` is
/// proof: what stands on disk now does not say what this hook wrote (Vesper's answer 41, point 1).
pub(crate) fn may_have_written() -> bool {
    WRITING.load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether there is no ledger in `own`: a writer then takes the project lock first ([`append`]).
pub(crate) fn absent(own: &Path) -> bool {
    matches!(opened(own), Ok(None))
}

/// `Err` where a record appended after `bytes` (`None`: there is no ledger) would stand in the place
/// of the history the policy record names, or where that record cannot say whether it would: no first
/// record, no start and no verdict makes another history of the project (Vesper's answers 33, point 8,
/// and 38, point 1). `bound` was read before the ledger, as in [`history`].
fn not_begun_anew(bound: &Result<Bound, String>, bytes: Option<&[u8]>) -> Result<(), String> {
    match (bound, bytes.and_then(baseline_in)) {
        (Ok(Bound::Nothing), _) | (Ok(Bound::Unknown) | Err(_), Some(_)) => Ok(()),
        (Ok(Bound::To(binding)), Some(now)) if named_by(binding, &now) => Ok(()),
        (Ok(Bound::To(_)), _) => Err(
            "it does not hold the history this project's policy record names, so nothing was written to it"
                .to_owned(),
        ),
        (Ok(Bound::Unknown), None) => Err(
            "it has no first record, and this project's policy record holds no whole binding that would say whether there was one, so nothing was written to it"
                .to_owned(),
        ),
        (Err(why), None) => Err(format!(
            "it has no first record, and {why}, so none was begun"
        )),
    }
}

/// The key of a session in the ledger ([`session_key`]), for a test that reads `start` records.
#[cfg(test)]
pub(crate) fn key_of(session: &str) -> String {
    session_key(session)
}

/// One line of the ledger as a record: a JSON object that gives no key twice, else `None`.
fn record(line: &str) -> Option<Value> {
    if crate::hook::has_duplicate_key(line) {
        return None;
    }
    serde_json::from_str::<Value>(line)
        .ok()
        .filter(Value::is_object)
}

/// The ledger's salt in `own`, made when it is missing: 32 bytes of the system's randomness in
/// hex, written to a file of this process and linked into place, which refuses a name that is
/// taken, so two first writers agree on one salt.
fn salt(own: &Path) -> Result<String, String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = own.join(SALT);
    let read = || -> Result<Option<String>, String> {
        let mut text = String::new();
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => {
                file.take(65)
                    .read_to_string(&mut text)
                    .map_err(|e| format!("its salt could not be read: {e}"))?;
                let text = text.trim_end_matches('\n');
                (text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
                    .then(|| Some(text.to_owned()))
                    .ok_or_else(|| "its salt is not 64 hex digits".to_owned())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("its salt could not be read: {e}")),
        }
    };
    if let Some(salt) = read()? {
        return Ok(salt);
    }
    let mut bytes = [0_u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .map_err(|e| format!("no salt could be drawn: {e}"))?;
    let made = bytes.iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    });
    let partial = own.join(format!("{SALT}.{}", crate::hook_run::random_hex()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&partial)
        .and_then(|mut file| file.write_all(format!("{made}\n").as_bytes()))
        .map_err(|e| format!("its salt could not be written: {e}"))?;
    let linked = std::fs::hard_link(&partial, &path);
    let _ = std::fs::remove_file(&partial);
    match linked {
        Ok(()) => Ok(made),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            read()?.ok_or_else(|| "its salt could not be read".to_owned())
        }
        Err(e) => Err(format!("its salt could not be written: {e}")),
    }
}

/// `agent verify-branch`'s usage.
pub(crate) const VERIFY_USAGE: &str = "deep-diff-forge agent verify-branch BASE..HEAD [--json]";
/// The most of the ledger `agent verify-branch` reads; a larger one is refused.
const WHOLE: u64 = 64 << 20;
/// What `agent verify-branch` cannot know, in its document and its text.
const CANNOT_KNOW: &str = "The ledger is a file in the repository's Git directory, written with the permissions of whoever works there, the agent included: a record is evidence that a stop decided so, not proof that the commit passes, and a ledger that is missing or was edited proves nothing. A commit made outside a session with the hooks, or in a clone, has no record here; the pull request's judge is the boundary.";

/// `agent verify-branch BASE..HEAD [--json]`: every commit of the range, as a stop lists a
/// session's commits, must have a stop record of the project's ledger that passed it, or a
/// clearance record; else exit 7 (`branch_unverified`) after the document. Reads the ledger only.
pub(crate) fn verify_branch(args: &[String]) {
    let positionals = crate::args::admit_or_exit(
        args,
        &crate::args::Spec {
            flags: &["--json"],
            valued: &[],
            positionals: 1,
        },
        VERIFY_USAGE,
    );
    let Some(range) = positionals.first().copied() else {
        eprintln!("error: the range BASE..HEAD is missing");
        eprintln!("usage: {VERIFY_USAGE}");
        std::process::exit(deep_diff_forge_core::exit::USAGE);
    };
    let mut doc = json!({
        "schema": "deep-diff-forge.agent-verify-branch.v0",
        "tool": {"name": "deep-diff-forge", "version": env!("CARGO_PKG_VERSION")},
        "range": range, "ledger": null, "commits": [], "verified": false, "unverified": null,
        "accepted_policy": null, "cannot_know": CANNOT_KNOW,
    });
    let class = deep_diff_forge_core::exit::refusal("branch_unverified");
    // Lane CFGHOOK of 0.11.2 (Vesper's answers 4 and 5): one discovery, and the door-wide
    // configuration listing of the repository it found, after the admission and before the
    // range, the ledger or the policy is read; a failed discovery, a hook definition, a refused
    // Git or a listing that cannot be read verifies nothing and exits 3. The door's one
    // discovery is the repository every later read here uses.
    crate::hook_run::Hold::begin_request();
    let read = std::env::current_dir()
        .map_err(|e| format!("the current directory cannot be read: {e}"))
        .and_then(|dir| {
            let door = crate::hook_run::door(&dir).unwrap_or_else(|refused| unlisted(&refused));
            let (own, commits) = crate::hook_run::branch_commits(&door, range)?;
            doc["ledger"] = json!(own.join(FILE).to_string_lossy());
            let records = whole(&own)?;
            // release 0.11.1 (ruling 6, F5): a pass counts as a stop's frontier counts it
            let seals = crate::hook_run::accepted_seals(&door)?;
            Ok((records, commits, seals))
        });
    match read {
        Err(why) => {
            doc["unverified"] = json!(why);
            let text = "the range or the ledger could not be read".to_owned();
            crate::refusal::pending(&[(class, text)]);
        }
        Ok((records, commits, seals)) => {
            let set = seals.as_ref().map(|(set, _)| set);
            // the records of each unit, once (a range of many commits read every record once a
            // commit: 100,000 commits took longer than a client waits)
            let mut by_unit: std::collections::BTreeMap<&str, Vec<&Value>> =
                std::collections::BTreeMap::new();
            for record in &records {
                if let Some(unit) = record["unit"].as_str() {
                    by_unit.entry(unit).or_default().push(record);
                }
            }
            doc["accepted_policy"] = seals
                .as_ref()
                .map_or(Value::Null, |(_, words)| json!(words));
            let verdicts: Vec<Value> = commits
                .iter()
                .map(|id| {
                    let unit = format!("commit:{id}");
                    verdict(
                        by_unit.get(unit.as_str()).map_or(&[][..], Vec::as_slice),
                        id,
                        set,
                    )
                })
                .collect();
            let not = verdicts.iter().filter(|v| v["verified"] != true).count();
            doc["commits"] = json!(verdicts);
            doc["verified"] = json!(not == 0);
            if not > 0 {
                let text = format!(
                    "{not} of {} commits are not verified by the ledger",
                    commits.len()
                );
                crate::refusal::pending(&[(class, text)]);
            }
        }
    }
    // a hook definition or a refused Git a later command's listing met (none of the door's
    // commands is classed as able to run a hook today; a later one is listed around)
    if let Some(hold) = crate::hook_run::Hold::met() {
        unlisted(&crate::hook_run::DoorRefused::Hold(hold));
    }
    if args.iter().any(|a| a == "--json") {
        crate::emit_pretty_json(&doc);
    } else {
        emitln!("{}", verify_text(&doc));
    }
    crate::refusal::finish();
}

/// `agent verify-branch` refused at its configuration listing: its words on the error stream,
/// nothing verified and no document, exit 3.
fn unlisted(refused: &crate::hook_run::DoorRefused) -> ! {
    eprintln!("error: verify-branch verified nothing: {}", refused.words());
    std::process::exit(deep_diff_forge_core::exit::IO);
}

/// What the ledger says of the commit `id`: `cleared` by a clearance record (a convention), else
/// the worst outcome a stop recorded (`fail`, `fail_stands`, `hold`), else `pass` when a stop
/// passed it, else `unjudged`, else `no_record`. Only `pass` and a clearance verify it. With it,
/// the runs of `agent check --session` recorded before the first stop that gave it a verdict.
///
/// Release 0.11.1 (ruling 6, F5): with `accepted` (the digests that were the project's accepted
/// policy) a `pass` record counts only when it is sealed to one of them, or has no seals (a
/// commit that changes nothing), as a stop's frontier counts it (R10); the others are counted
/// (`passes_not_accepted`) and passed over.
fn verdict(
    records: &[&Value],
    id: &str,
    accepted: Option<&std::collections::BTreeSet<String>>,
) -> Value {
    let mine = records.iter().copied();
    let counts = |r: &&Value| {
        r["outcome"] != "pass"
            || accepted.is_none_or(|set| {
                r["seals"]["policy_sha256"]
                    .as_str()
                    .is_none_or(|policy| set.contains(policy))
            })
    };
    let not_accepted = mine
        .clone()
        .filter(|r| r["kind"] == "stop" && !counts(r))
        .count();
    let stops = mine.clone().filter(|r| r["kind"] == "stop").filter(counts);
    let has = |outcome: &str| stops.clone().any(|r| r["outcome"] == outcome);
    let outcome = OUTCOMES
        .into_iter()
        .find(|outcome| has(outcome))
        .unwrap_or("no_record");
    let cleared = mine.clone().any(|r| r["kind"] == "clearance");
    let checks = stops
        .clone()
        .find(|r| r["outcome"] != "unjudged")
        .map_or(Value::Null, |r| r["agent_checks"].clone());
    json!({
        "commit": id, "outcome": outcome, "cleared": cleared,
        "verified": cleared || outcome == "pass", "records": stops.count(),
        "agent_checks": checks, "passes_not_accepted": not_accepted,
    })
}

/// The text form of `agent verify-branch`.
fn verify_text(doc: &Value) -> String {
    let mut out = Vec::new();
    for commit in doc["commits"].as_array().into_iter().flatten() {
        let id = crate::hook::short_id(commit["commit"].as_str().unwrap_or_default(), 12);
        let mut line = format!("{id} {}", commit["outcome"].as_str().unwrap_or_default());
        if commit["cleared"] == true {
            line.push_str(", cleared by a clearance record (a convention, not a verdict)");
        }
        if let Some(passes) = commit["passes_not_accepted"].as_u64().filter(|n| *n > 0) {
            let (records, are) = if passes == 1 {
                ("1 pass record".to_owned(), "is")
            } else {
                (format!("{passes} pass records"), "are")
            };
            let _ = write!(
                line,
                "; {records} sealed to a policy that was never this project's accepted policy {are} not counted"
            );
        }
        if let Some(runs) = commit["agent_checks"]["runs"].as_u64() {
            let _ = write!(
                line,
                "; checked {runs} times with agent check --session before its stop, {} failed",
                commit["agent_checks"]["failed"]
            );
        }
        out.push(line);
    }
    if let Some(why) = doc["unverified"].as_str() {
        out.push(format!(
            "UNVERIFIED: {}",
            deep_diff_forge_core::display_safe(why)
        ));
    } else {
        let all = doc["commits"].as_array().map_or(0, Vec::len);
        let verified = (doc["commits"].as_array().into_iter().flatten())
            .filter(|c| c["verified"] == true)
            .count();
        out.push(format!(
            "{verified} of {all} commits are verified by the ledger."
        ));
    }
    if let Some(words) = doc["accepted_policy"].as_str() {
        out.push(words.to_owned());
    }
    out.push(CANNOT_KNOW.to_owned());
    out.join("\n")
}

/// Every record of the ledger in `own`, for `agent verify-branch`; none when there is no ledger.
/// A line that is not a record of this build (not an object, another version, or a record that
/// is not whole as its kind is written: [`is_whole_record`]), a record of a newer build, a last
/// line that is not whole, a ledger over [`WHOLE`] or anything but a regular file at its name:
/// refused whole, so a damaged record never reads as a missing one.
fn whole(own: &Path) -> Result<Vec<Value>, String> {
    let shown = crate::hook::shown_path(&own.join(FILE).to_string_lossy());
    let Some(text) = whole_text(own)? else {
        return Ok(Vec::new());
    };
    if !text.is_empty() && !text.ends_with('\n') {
        return Err(format!("the last line of the ledger {shown} is not whole"));
    }
    let mut records = Vec::new();
    each_record(&text, (0, &shown), |record| records.push(record))?;
    Ok(records)
}

/// Give `each` the records of `text`, lines of the ledger `shown` after `before` others, in order.
/// `Err` at the first line that is no record of this build, whole as its kind is written
/// ([`is_whole_record`]): what is not a record is never passed over, wherever it stands. A last
/// line without its newline is a record where it is one.
fn each_record(
    text: &str,
    (before, shown): (usize, &str),
    mut each: impl FnMut(Value),
) -> Result<(), String> {
    for (at, line) in text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
    {
        let damaged = || {
            format!(
                "line {} of the ledger {shown} is not a record of this build",
                before + at + 1
            )
        };
        let record = record(line).ok_or_else(damaged)?;
        match record["v"].as_u64() {
            Some(VERSION) => {}
            Some(newer) if newer > VERSION => {
                return Err(format!(
                    "the ledger {shown} holds records of a newer build (v{newer}; this one reads v{VERSION})"
                ));
            }
            _ => return Err(damaged()),
        }
        if !is_whole_record(&record) {
            return Err(damaged());
        }
        each(record);
    }
    Ok(())
}

/// The ledger in `own` as a message names it.
fn shown(own: &Path) -> String {
    crate::hook::shown_path(&own.join(FILE).to_string_lossy())
}

thread_local! {
    /// The first bytes that [`check`] found whole, up to a newline: how many, and their SHA-256. A
    /// stop reads the ledger some five times, once under the lock its writers wait for.
    static CHECKED: std::cell::RefCell<(usize, String)> = const { std::cell::RefCell::new((0, String::new())) };
}

/// `Err` where the ledger's `bytes` are not whole: over [`WHOLE`], not text, or with a line that is
/// no record of this build ([`each_record`]). Bytes this process found whole before are not parsed
/// again.
fn check(bytes: &[u8], shown: &str) -> Result<(), String> {
    if bytes.len() as u64 > WHOLE {
        return Err(format!("the ledger {shown} is larger than {WHOLE} bytes"));
    }
    let known = CHECKED.with_borrow(|(count, sha256)| {
        bytes
            .get(..*count)
            .is_some_and(|first| deep_diff_forge_core::sha256_hex(first) == *sha256)
            .then_some(*count)
    });
    let (first, rest) = bytes.split_at(known.unwrap_or(0));
    let text = std::str::from_utf8(rest).map_err(|_| format!("the ledger {shown} is not text"))?;
    let before = first.split(|byte| *byte == b'\n').count() - 1;
    each_record(text, (before, shown), |_| ())?;
    let lines = (bytes.iter().rposition(|byte| *byte == b'\n')).map_or(0, |at| at + 1);
    let sha256 = deep_diff_forge_core::sha256_hex(bytes.split_at(lines).0);
    CHECKED.with_borrow_mut(|checked| *checked = (lines, sha256));
    Ok(())
}

/// The bytes of the ledger in `own` for a reader that decides by them, `None` where there is none.
/// `Err` where they are not whole ([`check`]). What reads as damage may be a record another hook is
/// writing: it is looked at again under the lock ([`whole_bytes`]) before it is said.
fn sound_bytes(own: &Path) -> Result<Option<Vec<u8>>, String> {
    let shown = shown(own);
    let Some(file) = opened(own)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(WHOLE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the ledger {shown} could not be read: {e}"))?;
    if check(&bytes, &shown).is_ok() {
        return Ok(Some(bytes));
    }
    let Some(bytes) = whole_bytes(own)? else {
        return Ok(None);
    };
    check(&bytes, &shown).map(|()| Some(bytes))
}

/// The outcomes a stop record gives a unit, the worst first, as [`verdict`] ranks them.
const OUTCOMES: [&str; 5] = ["fail", "fail_stands", "hold", "pass", "unjudged"];

/// Whether `record` (an object of this build's `v`) is whole as its kind is written: every
/// member this build writes for the kind is there, of its type and with a value this build
/// writes, so [`verdict`] never meets a record whose `unit` or `outcome` it cannot read. The
/// kinds and their writers: `stop` ([`append_stop`]), `check` ([`append_check`]), `baseline`
/// and `start` ([`begin`], [`append_baseline`]); a `clearance` is written by a person,
/// and its documented form is `v`, `kind` and a `unit` that names a commit. A member this build
/// does not write is not read, and is passed over. A stop's members must also agree as the stop
/// writes them: the outcome is the one of its class ([`outcome_of`]); a blocked turn only for a
/// class that holds a stop, and always for `fail`; a commit's and the stop's `worktree` null, a
/// tree's a string; seals never on the unit `stop`, a tree's without the patch's and the
/// verdict's digests, a commit's with the patch's. A stop's `policy_snapshot_sha256` (release
/// 0.11.1) is a SHA-256 where it is there; a record of 0.11.0 has none.
fn is_whole_record(record: &Value) -> bool {
    let has = |name: &str| record.get(name);
    let text = |name: &str| has(name).and_then(Value::as_str);
    let count = |value: Option<&Value>| value.and_then(Value::as_u64);
    let text_or_null = |value: Option<&Value>| value.is_some_and(|v| v.is_null() || v.is_string());
    let session = || text("session").is_some_and(is_session_key);
    let commit = |unit: &str| unit.strip_prefix("commit:").is_some_and(is_commit_id);
    match text("kind") {
        Some("stop") => {
            let checks = has("agent_checks");
            let runs = count(checks.and_then(|c| c.get("runs")));
            let failed = count(checks.and_then(|c| c.get("failed")));
            let unit = text("unit").unwrap_or_default();
            let tree = is_tree_unit(unit);
            let class = text("class").and_then(crate::hook::reason::ReasonClass::from_code);
            let outcome = text("outcome");
            let blocked = count(has("blocked_turns"));
            let seals = has("seals").is_some_and(|seals| {
                seals.is_null()
                    || (unit != "stop"
                        && seals.get("policy_sha256").is_some_and(Value::is_string)
                        && seals.get("ranker_sha256").is_some_and(Value::is_string)
                        && (seals.get("patch_sha256").is_some_and(Value::is_null) == tree)
                        && text_or_null(seals.get("patch_sha256"))
                        && seals
                            .get("verdict_sha256")
                            .is_some_and(|v| v.is_null() || !tree)
                        && text_or_null(seals.get("verdict_sha256")))
            });
            session()
                && (unit == "stop" || commit(unit) || tree)
                && (if tree {
                    text("worktree").is_some()
                } else {
                    has("worktree").is_some_and(Value::is_null)
                })
                && class.is_some_and(|class| outcome == Some(outcome_of(class)))
                && matches!(blocked, Some(0 | 1))
                && (blocked == Some(0) || class.is_some_and(|class| class.row().2 != "never"))
                && (outcome != Some("fail") || blocked == Some(1))
                && matches!((runs, failed), (Some(runs), Some(failed)) if failed <= runs)
                && has("ignored_elsewhere").is_some_and(Value::is_null)
                && seals
                // (0.11.1: absent in a record of 0.11.0, a digest in this build's)
                && has("policy_snapshot_sha256").is_none_or(|v| v.as_str().is_some_and(is_sha256))
        }
        Some("check") => {
            session()
                && matches!((count(has("units")), count(has("failed"))),
                    (Some(units), Some(failed)) if failed <= units)
        }
        Some("baseline") => has("head").is_some() && baseline_of(record).is_some(),
        Some("start") => {
            session() && text("worktree").is_some() && text("base").is_some_and(is_commit_id)
        }
        Some("clearance") => text("unit").is_some_and(commit),
        _ => false,
    }
}

/// The outcome a stop records for a unit of `class`, by its family in the registry: `pass`, a
/// failure that blocks (`fail.new`) or stands (`fail.stands`, `fail.unsaved_continuing`), a hold
/// (`hold.*`), else `unjudged` ([`crate::hook::class_of`] and the stops' own records).
fn outcome_of(class: crate::hook::reason::ReasonClass) -> &'static str {
    match class.as_str() {
        "pass" => "pass",
        "fail.new" => "fail",
        code if code.starts_with("fail.") => "fail_stands",
        code if code.starts_with("hold.") => "hold",
        _ => "unjudged",
    }
}

/// A SHA-256 as a record gives it: 64 lowercase hex digits.
fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A session's key as a record gives it ([`session_key`]): 16 lowercase hex digits.
fn is_session_key(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A tree's unit as [`append_stop`] writes it: `tree:<digest>:<kind>`, the digest 32 lowercase
/// hex digits or `unread`, the kind `uncommitted` or `staged`.
fn is_tree_unit(unit: &str) -> bool {
    let Some((digest, kind)) = unit
        .strip_prefix("tree:")
        .and_then(|rest| rest.split_once(':'))
    else {
        return false;
    };
    let salted = digest.len() == 32
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (salted || digest == "unread") && matches!(kind, "uncommitted" | "staged")
}

/// The ledger in `own`, opened to be read whole; `None` when there is none. Anything but a regular
/// file at its name, or one over [`WHOLE`], is an error.
fn opened(own: &Path) -> Result<Option<std::fs::File>, String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = own.join(FILE);
    let shown = crate::hook::shown_path(&path.to_string_lossy());
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("the ledger {shown} could not be opened: {e}")),
    };
    match file.metadata() {
        Ok(found) if found.is_file() && found.len() <= WHOLE => Ok(Some(file)),
        Ok(found) if found.is_file() => {
            Err(format!("the ledger {shown} is larger than {WHOLE} bytes"))
        }
        _ => Err(format!("the ledger {shown} is not a regular file")),
    }
}

/// The text of the ledger in `own`, read whole; `None` when there is none ([`opened`]).
fn whole_text(own: &Path) -> Result<Option<String>, String> {
    let Some(file) = opened(own)? else {
        return Ok(None);
    };
    let mut text = String::new();
    file.take(WHOLE).read_to_string(&mut text).map_err(|e| {
        let path = own.join(FILE);
        let shown = crate::hook::shown_path(&path.to_string_lossy());
        format!("the ledger {shown} could not be read: {e}")
    })?;
    Ok(Some(text))
}

/// How long a reader waits for the writers of the ledger ([`whole_bytes`]).
const READ_WAIT: Duration = Duration::from_millis(200);

/// What `flock` answered for the ledger: the lock, or the file back with the errno.
type Flocked = Result<nix::fcntl::Flock<std::fs::File>, (std::fs::File, nix::errno::Errno)>;

/// The bytes of the ledger in `own`, whatever they are, as they were at one moment; `None` when
/// there is none ([`opened`]). They are read under a shared lock, had within [`READ_WAIT`]: a writer
/// takes the exclusive one for its whole append ([`append`]). A lock that comes after that is let go,
/// and none is asked for after it; how long the reading then takes is not bounded here. `Err` where
/// the lock is not had, for whatever cause, a file system without locks among them, and where what
/// was read is not the whole of the file at the ledger's name.
fn whole_bytes(own: &Path) -> Result<Option<Vec<u8>>, String> {
    whole_bytes_by(own, READ_WAIT, |file| {
        nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockSharedNonblock)
    })
}

/// [`whole_bytes`], with `wait` for [`READ_WAIT`] and `flock` for the call that locks the ledger (a
/// test puts an errno there, or a lock that comes late).
#[expect(
    clippy::disallowed_methods,
    reason = "the ledger door: a hook waits a bounded time, in short sleeps, for a writer of the ledger"
)]
fn whole_bytes_by(
    own: &Path,
    wait: Duration,
    mut flock: impl FnMut(std::fs::File) -> Flocked,
) -> Result<Option<Vec<u8>>, String> {
    use nix::errno::Errno;
    use std::os::unix::fs::MetadataExt as _;
    let Some(mut file) = opened(own)? else {
        return Ok(None);
    };
    let until = std::time::Instant::now() + wait;
    let left = || until.saturating_duration_since(std::time::Instant::now());
    let lock = loop {
        match flock(file) {
            Ok(lock) => {
                if left().is_zero() {
                    drop(lock);
                    return Err("the ledger's lock was not had in time".to_owned());
                }
                break lock;
            }
            Err((back, Errno::EWOULDBLOCK | Errno::EINTR)) => {
                std::thread::sleep(left().min(Duration::from_millis(10)));
                if left().is_zero() {
                    return Err("another hook held the ledger's lock".to_owned());
                }
                file = back;
            }
            Err((_, errno)) => {
                return Err(format!("the ledger's lock could not be taken: {errno}"));
            }
        }
    };
    let failed = |e: std::io::Error| format!("the ledger could not be read: {e}");
    let mut bytes = Vec::new();
    let file: &std::fs::File = &lock;
    file.take(WHOLE + 1)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    // (what holds to no lock may still have cut it, added to it or put another in its place)
    let (read, named) = (
        file.metadata().map_err(failed)?,
        std::fs::symlink_metadata(own.join(FILE)).map_err(failed)?,
    );
    let whole = bytes.len() as u64 <= WHOLE && bytes.len() as u64 == read.len();
    if !whole || (read.dev(), read.ino()) != (named.dev(), named.ino()) {
        return Err("the ledger was changed while it was read".to_owned());
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook::reason::ReasonClass;
    use deep_diff_forge_testkit::Scratch;

    const ID: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "89abcdef0123456789abcdef0123456789abcdef";
    const WAIT: Duration = Duration::from_secs(5);

    /// [`begin`] of a start of `session` that nothing is known of but its base: what the tests of the
    /// ledger's writers record one with.
    fn append_start(
        own: &Path,
        session: &str,
        worktree: &str,
        base: Option<&str>,
        baseline: Option<&Baseline>,
        held: Option<&crate::policy_record::ProjectLock>,
        wait: Duration,
    ) -> Result<bool, String> {
        let begun = Begin {
            key: &session_key(session),
            worktree,
            base,
            baseline: baseline.filter(|b| b.tips.len() <= BASELINE_TIPS),
            alone: true,
            before: None,
            explained: &[],
        };
        begin(own, &begun, held, wait)
    }

    /// A ledger written by every writer of this build in a scratch directory: a stop record for
    /// every reason class with the outcome a stop gives it, the unit names in turn (seals of a
    /// commit, of a tree, with and without the verdict's digest, and none; none on the unit
    /// `stop`), blocked where the class holds a stop (both ways for `hold.version_gap`), a check,
    /// a baseline and a start, then the minimal clearance the reference documents, as a person
    /// appends it.
    fn written(label: &str) -> (Scratch, std::path::PathBuf, String) {
        let scratch = Scratch::new(&format!("ledger-unit-{label}"));
        let own = scratch.path().to_path_buf();
        let held = crate::policy_record::lock(&own, Duration::from_secs(5)).unwrap();
        let names = [
            Name::Commit(ID.to_owned()),
            Name::Tree {
                patch: Some("d".repeat(64)),
                kind: "uncommitted",
                tree: "m".to_owned(),
            },
            Name::Tree {
                patch: None,
                kind: "staged",
                tree: "x0123456789abcde".to_owned(),
            },
            Name::Stop,
        ];
        let mut units: Vec<Unit> = (ReasonClass::ALL.iter().enumerate())
            .map(|(at, class)| Unit {
                name: names[at % names.len()].clone(),
                outcome: outcome_of(*class),
                class: *class,
                seals: (at % 3 != 0 && at % names.len() != 3).then(|| Seals {
                    policy: "a".repeat(64),
                    patch: "b".repeat(64),
                    ranker: "c".repeat(64),
                    verdict: (at % 2 == 0).then(|| "e".repeat(64)),
                }),
                blocked: *class == ReasonClass::FailNew
                    || (class.row().2 != "never" && at % 2 == 0),
            })
            .collect();
        units.push(Unit {
            name: Name::Commit("fedcba9876543210fedcba9876543210fedcba98".to_owned()),
            outcome: "hold",
            class: ReasonClass::HoldVersionGap,
            seals: None,
            blocked: true,
        });
        append_stop(
            &own,
            "session-a",
            &units,
            &"5".repeat(64),
            Some(&held),
            WAIT,
        )
        .unwrap();
        append_check(&own, "session-a", 3, 1, Some(&held), WAIT).unwrap();
        let baseline = Baseline {
            tips: vec![ID.to_owned(), OTHER.to_owned()],
            head: Some(ID.to_owned()),
        };
        assert!(
            append_start(
                &own,
                "session-b",
                "m",
                Some(ID),
                Some(&baseline),
                Some(&held),
                WAIT
            )
            .unwrap()
        );
        let mut text = std::fs::read_to_string(own.join(FILE)).unwrap();
        let _ = writeln!(
            text,
            "{{\"v\":1,\"kind\":\"clearance\",\"unit\":\"commit:{ID}\"}}"
        );
        std::fs::write(own.join(FILE), &text).unwrap();
        (scratch, own, text)
    }

    /// The first record of `kind` in `text` that `pick` takes.
    fn first(text: &str, kind: &str, pick: impl Fn(&Value) -> bool) -> Value {
        text.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|r| r["kind"] == kind && pick(r))
            .unwrap_or_else(|| panic!("no {kind} record: {text}"))
    }

    /// `whole` of a ledger that is `text` and then `record`.
    fn read_with(own: &Path, text: &str, record: &Value) -> Result<Vec<Value>, String> {
        std::fs::write(own.join(FILE), format!("{text}{record}\n")).map_err(|e| e.to_string())?;
        whole(own)
    }

    /// Every record each writer of this build writes is whole, and so is the minimal clearance;
    /// the ledger reads in full, one record a line.
    #[test]
    fn every_record_this_build_writes_is_whole() {
        let (_scratch, own, text) = written("every-writer");
        let records = whole(&own).unwrap_or_else(|e| panic!("{e}: {text}"));
        assert_eq!(records.len(), ReasonClass::ALL.len() + 5, "{text}");
        for kind in ["stop", "check", "baseline", "start", "clearance"] {
            assert!(records.iter().any(|r| r["kind"] == kind), "{kind}: {text}");
        }
        for outcome in OUTCOMES {
            assert!(records.iter().any(|r| r["outcome"] == outcome), "{outcome}");
        }
    }

    /// Each member a record of its kind is written with: (kind, the member, a value of a wrong
    /// type, values of the right type that this build does not write).
    const MEMBERS: &[(&str, &str, &str, &[&str])] = &[
        (
            "stop",
            "/session",
            "7",
            &["\"ABCDEF0123456789\"", "\"0123\""],
        ),
        ("stop", "/worktree", "1", &[]),
        (
            "stop",
            "/unit",
            "1",
            &[
                "\"later\"",
                "\"commit:0123\"",
                "\"tree:unread:both\"",
                "\"tree:0123:staged\"",
                "\"Stop\"",
            ],
        ),
        ("stop", "/outcome", "1", &["\"held\"", "\"PASS\"", "\"\""]),
        ("stop", "/class", "null", &["\"pass.maybe\"", "\"\""]),
        ("stop", "/blocked_turns", "\"1\"", &["2"]),
        ("stop", "/agent_checks", "[]", &[]),
        ("stop", "/agent_checks/runs", "\"0\"", &["-1"]),
        ("stop", "/agent_checks/failed", "\"0\"", &["5"]),
        ("stop", "/ignored_elsewhere", "0", &[]),
        ("stop", "/seals", "\"sealed\"", &[]),
        ("stop", "/seals/policy_sha256", "1", &[]),
        ("stop", "/seals/ranker_sha256", "null", &[]),
        ("stop", "/seals/patch_sha256", "1", &[]),
        ("stop", "/seals/verdict_sha256", "1", &[]),
        ("check", "/session", "null", &["\"session-a\""]),
        ("check", "/units", "\"3\"", &["-1"]),
        ("check", "/failed", "\"1\"", &["4"]),
        ("baseline", "/head", "1", &["\"HEAD\""]),
        ("baseline", "/tips", "\"x\"", &["[\"abc\"]"]),
        ("baseline", "/tips_count", "\"2\"", &["3"]),
        ("baseline", "/tips_sha256", "1", &["\"00\""]),
        ("start", "/session", "1", &["\"\""]),
        ("start", "/worktree", "null", &[]),
        ("start", "/base", "1", &["\"abc\"", "\"HEAD\""]),
        (
            "clearance",
            "/unit",
            "1",
            &["\"commit:0123\"", "\"stop\"", "\"commit:\""],
        ),
    ];

    /// Each member a record of its kind is written with, missing, of a wrong type, or with a
    /// value this build does not write: the ledger is refused whole, with the line named.
    #[test]
    fn a_record_missing_a_member_or_with_a_wrong_or_unknown_value_refuses_the_ledger() {
        let (_scratch, own, text) = written("damaged");
        let commit = format!("commit:{ID}");
        let stop = first(&text, "stop", |r| {
            r["unit"] == commit.as_str() && r["seals"]["verdict_sha256"].is_string()
        });
        let samples = [
            ("stop", stop),
            ("check", first(&text, "check", |_| true)),
            ("baseline", first(&text, "baseline", |_| true)),
            ("start", first(&text, "start", |_| true)),
            ("clearance", first(&text, "clearance", |_| true)),
        ];
        let line = text.lines().count() + 1;
        let refused = |what: &str, record: &Value| {
            let Err(why) = read_with(&own, &text, record) else {
                panic!("{what}: the ledger was read, not refused: {record}")
            };
            assert!(
                why.contains(&format!("line {line} of the ledger"))
                    && why.contains("is not a record of this build"),
                "{what}: {why}"
            );
        };
        for (kind, sample) in &samples {
            let common: [(&str, &str, &[&str]); 2] = [
                ("/v", "\"1\"", &["0"]),
                ("/kind", "1", &["\"Stop\"", "\"pass\""]),
            ];
            let mut all = common.to_vec();
            all.extend(
                MEMBERS
                    .iter()
                    .filter(|m| m.0 == *kind)
                    .map(|m| (m.1, m.2, m.3)),
            );
            for (member, wrong, unknown) in all {
                let (parent, name) = member.rsplit_once('/').unwrap();
                let mut missing = sample.clone();
                missing
                    .pointer_mut(parent)
                    .and_then(Value::as_object_mut)
                    .and_then(|object| object.remove(name))
                    .unwrap_or_else(|| panic!("{kind} has no {member}: {sample}"));
                refused(&format!("{kind} without {member}"), &missing);
                for value in std::iter::once(&wrong).chain(unknown) {
                    let mut changed = sample.clone();
                    *changed.pointer_mut(member).unwrap() = serde_json::from_str(value).unwrap();
                    refused(&format!("{kind} with {member} {value}"), &changed);
                }
            }
        }
        // a record of a newer build is still refused as one
        let mut newer = samples[0].1.clone();
        newer["v"] = json!(2);
        let why = read_with(&own, &text, &newer).map(|_| ()).unwrap_err();
        assert!(why.contains("holds records of a newer build (v2"), "{why}");
    }

    /// A member of a record set to a value written as JSON.
    type Change = (&'static str, &'static str);

    /// A stop record whose members are each valid but do not agree as a stop writes them, as
    /// (what, the sample it changes, the members set to JSON values; `@commit` and `@tree` are
    /// those samples' seals).
    const DISAGREE: &[(&str, &str, &[Change])] = &[
        (
            "pass with fail.new",
            "commit",
            &[("outcome", "\"pass\""), ("class", "\"fail.new\"")],
        ),
        (
            "pass with hold.rule",
            "commit",
            &[("outcome", "\"pass\""), ("class", "\"hold.rule\"")],
        ),
        (
            "hold with pass",
            "commit",
            &[("outcome", "\"hold\""), ("class", "\"pass\"")],
        ),
        (
            "unjudged with pass",
            "commit",
            &[("outcome", "\"unjudged\""), ("class", "\"pass\"")],
        ),
        (
            "fail with fail.stands",
            "commit",
            &[
                ("outcome", "\"fail\""),
                ("class", "\"fail.stands\""),
                ("blocked_turns", "1"),
            ],
        ),
        (
            "fail_stands with fail.new",
            "commit",
            &[("outcome", "\"fail_stands\""), ("class", "\"fail.new\"")],
        ),
        (
            "hold with state.damaged",
            "commit",
            &[("outcome", "\"hold\""), ("class", "\"state.damaged\"")],
        ),
        (
            "unjudged with hold.rule",
            "commit",
            &[("outcome", "\"unjudged\""), ("class", "\"hold.rule\"")],
        ),
        (
            "a blocked pass",
            "commit",
            &[
                ("outcome", "\"pass\""),
                ("class", "\"pass\""),
                ("blocked_turns", "1"),
            ],
        ),
        (
            "a blocked hold.rule",
            "commit",
            &[
                ("outcome", "\"hold\""),
                ("class", "\"hold.rule\""),
                ("blocked_turns", "1"),
            ],
        ),
        (
            "a fail not blocked",
            "commit",
            &[
                ("outcome", "\"fail\""),
                ("class", "\"fail.new\""),
                ("blocked_turns", "0"),
            ],
        ),
        (
            "a commit with a worktree",
            "commit",
            &[("worktree", "\"m\"")],
        ),
        (
            "a tree with a null worktree",
            "tree",
            &[("worktree", "null")],
        ),
        ("seals on the unit stop", "stop", &[("seals", "@commit")]),
        (
            "a tree's seals with a patch digest",
            "tree",
            &[("seals", "@commit")],
        ),
        (
            "a commit's seals with no patch digest",
            "commit",
            &[("seals", "@tree")],
        ),
    ];

    /// [`DISAGREE`]: each such record refuses the ledger whole, with the line named (the
    /// coordinator's probe of the fix round: a pass whose class says it failed verified the
    /// branch).
    #[test]
    fn a_stop_record_whose_members_disagree_refuses_the_ledger() {
        let (_scratch, own, text) = written("disagree");
        let line = text.lines().count() + 1;
        let samples = [
            (
                "commit",
                first(&text, "stop", |r| {
                    r["unit"] == format!("commit:{ID}").as_str()
                        && r["seals"]["verdict_sha256"].is_string()
                }),
            ),
            (
                "tree",
                first(&text, "stop", |r| {
                    r["unit"].as_str().is_some_and(|u| u.starts_with("tree:"))
                        && r["seals"].is_object()
                }),
            ),
            ("stop", first(&text, "stop", |r| r["unit"] == "stop")),
        ];
        let sample = |name: &str| {
            samples
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, r)| r.clone())
                .unwrap()
        };
        for (what, of, changes) in DISAGREE {
            let mut record = sample(of);
            for (member, value) in *changes {
                record[*member] = match value.strip_prefix('@') {
                    Some(seals) => sample(seals)["seals"].clone(),
                    None => serde_json::from_str(value).unwrap(),
                };
            }
            let Err(why) = read_with(&own, &text, &record) else {
                panic!("{what}: the ledger was read, not refused: {record}")
            };
            assert!(
                why.contains(&format!("line {line} of the ledger")),
                "{what}: {why}"
            );
        }
    }

    /// The forms the reference calls valid stay whole: the minimal clearance (and one with a
    /// note of the person's), the unit `stop` and a tree's unit with its digest or `unread`, a
    /// null worktree, null seals and a tree's seals without the patch's and the verdict's
    /// digests, a baseline whose `head` is null; a member this build does not write is passed
    /// over.
    #[test]
    fn the_documented_forms_and_null_members_are_whole() {
        let (_scratch, own, text) = written("documented");
        let accepted = |what: &str, record: &Value| {
            read_with(&own, &text, record).unwrap_or_else(|e| panic!("{what}: {e}"));
        };
        let mut clearance = json!({"v": 1, "kind": "clearance", "unit": format!("commit:{OTHER}")});
        accepted("minimal clearance", &clearance);
        clearance["by"] = json!("a person");
        accepted("clearance with a note", &clearance);
        for unit in [
            "stop",
            "tree:unread:staged",
            "tree:0123456789abcdef0123456789abcdef:uncommitted",
        ] {
            let mut stop = first(&text, "stop", |r| {
                r["unit"].as_str().is_some_and(|u| u.starts_with("commit:"))
            });
            stop["unit"] = json!(unit);
            stop["worktree"] = if unit == "stop" {
                Value::Null
            } else {
                json!("m")
            };
            stop["seals"] = Value::Null;
            accepted(unit, &stop);
        }
        // what a writer can make and verdict does not read stays whole: a pass with no seals, a
        // commit's seals with no verdict digest, a pass on the unit `stop`, and a blocked turn
        // for each class that holds a stop, of the outcome of its class
        let mut pass = first(&text, "stop", |r| r["outcome"] == "pass");
        pass["seals"] = Value::Null;
        accepted("a pass with no seals", &pass);
        pass["unit"] = json!("stop");
        accepted("a pass on the unit stop", &pass);
        let mut sealed = first(&text, "stop", |r| {
            r["seals"]["verdict_sha256"].is_string()
                && r["unit"].as_str().is_some_and(|u| u.starts_with("commit:"))
        });
        sealed["seals"]["verdict_sha256"] = Value::Null;
        accepted("a commit's seals with no verdict digest", &sealed);
        for (class, outcome) in [
            ("fail.new", "fail"),
            ("hold.version_gap", "hold"),
            ("work.unreadable", "unjudged"),
            ("work.skip_worktree", "unjudged"),
        ] {
            let mut blocked = first(&text, "stop", |_| true);
            (
                blocked["class"],
                blocked["outcome"],
                blocked["blocked_turns"],
            ) = (json!(class), json!(outcome), json!(1));
            accepted(class, &blocked);
        }
        let tree_seals = first(&text, "stop", |r| {
            r["unit"].as_str().is_some_and(|u| u.starts_with("tree:")) && r["seals"].is_object()
        });
        assert!(
            tree_seals["seals"]["patch_sha256"].is_null(),
            "{tree_seals}"
        );
        accepted("tree seals", &tree_seals);
        let mut baseline = first(&text, "baseline", |_| true);
        baseline["head"] = Value::Null;
        accepted("baseline with no head", &baseline);
        let mut extra = first(&text, "stop", |_| true);
        extra["later_member"] = json!({"any": "value"});
        accepted("a member this build does not write", &extra);
    }

    /// The frontier's reader refuses what `whole` refuses (package NOANS of 0.11.2; until then it
    /// passed over a stop record with no outcome), but for a whole last record without its newline.
    #[test]
    fn the_frontier_refuses_a_record_that_verify_branch_refuses() {
        let (_scratch, own, text) = written("frontier");
        let mut damaged = first(&text, "stop", |r| r["outcome"] == "pass");
        damaged["unit"] = json!(format!("commit:{OTHER}"));
        damaged.as_object_mut().unwrap().remove("outcome");
        assert!(read_with(&own, &text, &damaged).is_err());
        for refused in [frontier(&own).map(|_| ()), first_baseline(&own).map(|_| ())] {
            let why = refused.unwrap_err();
            assert!(why.contains("is not a record of this build"), "{why}");
        }
        damaged["outcome"] = json!("pass");
        assert!(read_with(&own, &text, &damaged).is_ok());
        assert!(frontier(&own).unwrap().judged.contains(OTHER));
        std::fs::write(own.join(FILE), text.trim_end()).unwrap();
        assert!(whole(&own).is_err());
        assert!(frontier(&own).unwrap().judged.contains(ID));
        assert!(first_baseline(&own).unwrap().is_some());
    }

    /// No writer adds a byte to a ledger that is not whole, wherever the damage is and also where
    /// this process read the ledger whole before.
    #[test]
    fn nothing_is_appended_to_a_ledger_that_is_not_whole() {
        let (_scratch, own, text) = written("append");
        let held = crate::policy_record::lock(&own, Duration::from_secs(5)).unwrap();
        assert!(frontier(&own).is_ok());
        let baseline = Baseline {
            tips: vec![ID.to_owned()],
            head: Some(ID.to_owned()),
        };
        let wait = Duration::from_millis(200);
        let half = text.len() / 2;
        let cases = [
            ("cut at the end", text.as_bytes()[..text.len() - 9].to_vec()),
            (
                "cut inside",
                [&text.as_bytes()[..half], &text.as_bytes()[half + 9..]].concat(),
            ),
            ("not text", [text.as_bytes(), b"\xff\n"].concat()),
            ("another line", [text.as_bytes(), b"a line\n"].concat()),
        ];
        for (how, bytes) in cases {
            std::fs::write(own.join(FILE), &bytes).unwrap();
            assert!(
                append_start(&own, "n", "t", Some(ID), Some(&baseline), Some(&held), wait).is_err(),
                "{how}"
            );
            assert!(
                append_baseline(&own, &baseline, Some(&held), wait).is_err(),
                "{how}"
            );
            assert!(
                append_check(&own, "n", 1, 0, Some(&held), wait).is_err(),
                "{how}"
            );
            assert_eq!(std::fs::read(own.join(FILE)).unwrap(), bytes, "{how}");
        }
        std::fs::write(own.join(FILE), &text).unwrap();
        append_check(&own, "n", 1, 0, Some(&held), wait).unwrap();
        assert!(std::fs::read_to_string(own.join(FILE)).unwrap().len() > text.len());
    }

    /// No writer puts a record in the place of the history that the policy record names, also where that
    /// history went after its caller looked (KI-495): no ledger is made, not an empty one either, and
    /// one that is there and is not that history keeps its bytes. With the history back each writes.
    #[test]
    fn nothing_is_written_in_the_place_of_the_history_the_policy_record_names() {
        let (_scratch, own, text) = written("not-anew");
        let held = crate::policy_record::lock(&own, Duration::from_secs(5)).unwrap();
        let wait = Duration::from_millis(200);
        let first = first_baseline(&own).unwrap().unwrap();
        let binding = crate::policy_record::Binding {
            policy: "warden.toml".to_owned(),
            baseline_head: first.head.clone(),
            baseline_tips_sha256: tips_sha256(&first.tips),
            policy_sha256: None,
        };
        let record = crate::policy_record::binding_value(&binding);
        crate::policy_record::append(&own, &held, &record).unwrap();
        let named = std::fs::read(own.join("policy.jsonl")).unwrap();
        // (the same `HEAD`, and one commit more that was there: another history all the same)
        let mut other = first.clone();
        other.tips.push("e".repeat(40));
        let refused = |how: &str| {
            for baseline in [&first, &other] {
                let start =
                    append_start(&own, "n", "t", Some(ID), Some(baseline), Some(&held), wait);
                assert!(start.is_err(), "{how}");
                // (a ledger with a first record is not given another: nothing to refuse)
                let first = append_baseline(&own, baseline, Some(&held), wait);
                assert!(!matches!(first, Ok(true)), "{how}");
            }
            assert!(
                append_check(&own, "n", 1, 0, Some(&held), wait).is_err(),
                "{how}"
            );
            assert_eq!(
                std::fs::read(own.join("policy.jsonl")).unwrap(),
                named,
                "{how}"
            );
        };

        // the file is gone when it would be made
        std::fs::remove_file(own.join(FILE)).unwrap();
        assert_eq!(history(&own), History::Missing);
        refused("no ledger");
        assert!(absent(&own), "a ledger was made");

        // a file is there when it would be written, and it is not the history
        let line = |baseline: &Baseline| {
            let record = json!({
                "v": VERSION, "kind": "baseline", "head": baseline.head,
                "tips_count": baseline.tips.len(), "tips_sha256": tips_sha256(&baseline.tips),
                "tips": baseline.tips,
            });
            format!("{record}\n")
        };
        for (how, bytes) in [
            ("empty", String::new()),
            ("another first record", line(&other)),
        ] {
            std::fs::write(own.join(FILE), &bytes).unwrap();
            refused(how);
            assert_eq!(
                std::fs::read_to_string(own.join(FILE)).unwrap(),
                bytes,
                "{how}"
            );
        }

        // the counterpart: the history itself
        std::fs::write(own.join(FILE), &text).unwrap();
        assert_eq!(history(&own), History::Usable);
        assert!(!append_start(&own, "n", "t", Some(ID), Some(&other), Some(&held), wait).unwrap());
        append_check(&own, "n", 1, 0, Some(&held), wait).unwrap();
        assert_eq!(first_baseline(&own).unwrap(), Some(first));
    }

    /// The ledger `text` without its first record.
    fn headless(text: &str) -> String {
        let headless = (text.lines())
            .filter(|line| !line.contains("\"kind\":\"baseline\""))
            .fold(String::new(), |all, line| all + line + "\n");
        assert!(!headless.is_empty() && headless.len() < text.len());
        headless
    }

    /// Beside the policy record in `own` as it stands, with no ledger, an empty one and `text` without its
    /// first record: no writer takes a record or makes a file, and no extent is given. `text` stands there
    /// after it.
    fn nothing_is_written(
        own: &Path,
        text: &str,
        first: &Baseline,
        held: &crate::policy_record::ProjectLock,
        what: &str,
    ) {
        let (ledger, record) = (own.join(FILE), own.join("policy.jsonl"));
        let (held, wait) = (Some(held), Duration::from_millis(200));
        for ledger_is in [None, Some(String::new()), Some(headless(text))] {
            std::fs::write(&ledger, ledger_is.as_deref().unwrap_or_default()).unwrap();
            if ledger_is.is_none() {
                std::fs::remove_file(&ledger).unwrap();
            }
            let policy = std::fs::read(&record).unwrap();
            assert!(
                append_start(own, "n", "t", Some(ID), Some(first), held, wait).is_err()
                    && append_baseline(own, first, held, wait).is_err()
                    && append_check(own, "n", 1, 0, held, wait).is_err()
                    && append_stop(own, "n", &[], "", held, wait).is_err(),
                "{what}: A RECORD was taken"
            );
            assert!(extent(own).is_err(), "{what}: AN EXTENT was given");
            let now = std::fs::read_to_string(&ledger).ok();
            assert_eq!(now, ledger_is, "{what}: THE LEDGER was written");
            assert_eq!(std::fs::read(&record).unwrap(), policy, "{what}");
        }
        std::fs::write(&ledger, text).unwrap();
    }

    /// What is left of a binding, wherever it was cut, does not say that there was no history (KI-495;
    /// Vesper's answers 53, B, and 54), nor does a file with no byte in it. With no ledger, an empty one or
    /// one with no first record no writer adds a byte or makes a file, and a resumption has nothing to be
    /// measured by. Beside its own ledger it can be bound again; a part that is not text can be read by
    /// nobody, and leaves the policy unknown there. Controls: the whole binding, and no file.
    #[test]
    fn a_binding_cut_at_any_byte_is_never_no_history() {
        let (_scratch, own, text) = written("cut-binding");
        let (ledger, record) = (own.join(FILE), own.join("policy.jsonl"));
        let held = crate::policy_record::lock(&own, Duration::from_secs(5)).unwrap();
        let wait = Duration::from_millis(200);
        let first = first_baseline(&own).unwrap().unwrap();
        let binding = crate::policy_record::Binding {
            policy: "w\u{e4}rden.toml".to_owned(),
            baseline_head: first.head.clone(),
            baseline_tips_sha256: tips_sha256(&first.tips),
            policy_sha256: None,
        };
        let line = crate::policy_record::binding_value(&binding).to_string();
        let headless = headless(&text);
        let mut not_text = 0;
        for kept in 0..line.len() {
            let what = format!("cut after {kept} bytes");
            let part = &line.as_bytes()[..kept];
            std::fs::write(&record, part).unwrap();
            let bound = crate::policy_record::bound(&own);
            let text_part = std::str::from_utf8(part).is_ok();
            if text_part {
                assert_eq!(bound, Ok(Bound::Unknown), "{what}");
                assert_eq!(history(&own), History::Usable, "{what}");
                assert_eq!(extent(&own), Ok(Extent::of(text.as_bytes())), "{what}");
            } else {
                not_text += 1;
                assert!(bound.is_err(), "{what}");
                assert!(matches!(history(&own), History::RecordUnread(_)), "{what}");
                assert!(extent(&own).is_err(), "{what}");
            }
            // (damage in the ledger keeps the extent, which says so, answer 50; not beside a record that
            // nobody can read)
            let damaged = format!("{headless}{{\"v\":1,\"ki");
            std::fs::write(&ledger, &damaged).unwrap();
            let kept_extent = extent(&own) == Ok(Extent::of(damaged.as_bytes()));
            assert_eq!(kept_extent, text_part, "{what}");
            let damaged = format!("{text}{{\"v\":1,\"ki");
            std::fs::write(&ledger, &damaged).unwrap();
            assert!(
                matches!(history(&own), History::Damaged(_, true)),
                "{what}: THE DAMAGE does not hold"
            );
            std::fs::write(&ledger, &text).unwrap();
            // (why it cannot be read is kept, where that is so)
            let unknown = |what: &str| {
                let now = history(&own);
                assert!(
                    matches!(&now, History::Unknown(why) if why.is_none() == text_part),
                    "{what}: {now:?}"
                );
            };
            std::fs::remove_file(&ledger).unwrap();
            unknown(&format!("{what}, no ledger"));
            std::fs::write(&ledger, &headless).unwrap();
            unknown(&format!("{what}, no first record"));
            nothing_is_written(&own, &text, &first, &held, &what);
        }
        assert_eq!(not_text, 1, "(control) one cut parts a character");

        // the whole binding, also without its newline
        std::fs::write(&record, &line).unwrap();
        assert_eq!(
            crate::policy_record::bound(&own),
            Ok(Bound::To(binding.clone()))
        );
        std::fs::remove_file(&ledger).unwrap();
        assert_eq!(history(&own), History::Missing);
        // no file: no history
        std::fs::remove_file(&record).unwrap();
        assert_eq!(history(&own), History::Usable);
        assert_eq!(extent(&own), Ok(Extent::empty()));
        assert!(append_start(&own, "n", "t", Some(ID), Some(&first), Some(&held), wait).unwrap());
    }

    /// A policy record that is there and cannot be read (not text behind its binding; a line of a newer
    /// build, also behind a cut one) says no more than a cut one of the history (KI-495; Vesper's answer
    /// 54, point 3): beside no ledger, an empty one or one with no first record it is not known, with why,
    /// and nothing is written. Beside the whole ledger only the accepted policy is not known.
    #[test]
    fn a_policy_record_that_cannot_be_read_is_never_no_history() {
        let (_scratch, own, text) = written("unread-record");
        let (ledger, record) = (own.join(FILE), own.join("policy.jsonl"));
        let held = crate::policy_record::lock(&own, Duration::from_secs(5)).unwrap();
        let first = first_baseline(&own).unwrap().unwrap();
        let binding = crate::policy_record::Binding {
            policy: "warden.toml".to_owned(),
            baseline_head: first.head.clone(),
            baseline_tips_sha256: tips_sha256(&first.tips),
            policy_sha256: None,
        };
        let line = crate::policy_record::binding_value(&binding).to_string();
        for (unread, why) in [
            ([line.as_bytes(), b"\n\xff"].concat(), "is not UTF-8 text"),
            (
                format!("{{\"v\":2}}\n{line}\n").into_bytes(),
                "line 1 is a record of a newer build",
            ),
            (
                b"{\"v\":1,\"ki\n{\"v\":2}\n".to_vec(),
                "line 2 is a record of a newer build",
            ),
        ] {
            std::fs::write(&record, &unread).unwrap();
            nothing_is_written(&own, &text, &first, &held, why);
            assert!(
                matches!(history(&own), History::RecordUnread(said) if said.contains(why)),
                "{why}: beside the whole ledger"
            );
            std::fs::write(&ledger, format!("{text}{{\"v\":1,\"ki")).unwrap();
            assert!(
                matches!(history(&own), History::Damaged(_, true)),
                "{why}: THE DAMAGE does not hold"
            );
            for left in [None, Some(String::new()), Some(headless(&text))] {
                match &left {
                    None => std::fs::remove_file(&ledger).unwrap(),
                    Some(bytes) => std::fs::write(&ledger, bytes).unwrap(),
                }
                assert!(
                    matches!(history(&own), History::Unknown(Some(said)) if said.contains(why)),
                    "{why}: {left:?}"
                );
            }
        }
    }

    /// What a resumption's note is measured by is refused and measured from one reading of the ledger,
    /// made after the policy record's (register KI-506; Vesper's answer 50, point 2): what stands on
    /// disk meanwhile is not asked. Missing or empty beside a named history, another first record and a
    /// policy record that cannot be read give no extent, damaged or not; damage alone keeps its own; and
    /// with no history named, no ledger is an empty one.
    #[test]
    fn an_extent_is_refused_and_measured_from_one_reading() {
        let (_scratch, own, text) = written("one-reading");
        let record = own.join("policy.jsonl");
        let read = |snapshot: Option<&str>| {
            let mut asked = 0;
            let found = extent_by(&own, || {
                asked += 1;
                // (a second reading would be told from the first)
                let given = if asked == 1 {
                    snapshot
                } else {
                    Some("{\"again\"\n")
                };
                Ok(given.map(|text| text.as_bytes().to_vec()))
            });
            assert_eq!(asked, 1, "THE LEDGER was read more than once");
            found
        };
        let of = |text: &str| Ok(Extent::of(text.as_bytes()));
        assert!(!record.exists(), "(control) no history is named");
        assert_eq!(read(None), Ok(Extent::empty()), "none named, no ledger");
        assert_eq!(read(Some("")), Ok(Extent::empty()), "none named, empty");

        let first = first_baseline(&own).unwrap().unwrap();
        let binding = crate::policy_record::Binding {
            policy: "warden.toml".to_owned(),
            baseline_head: first.head.clone(),
            baseline_tips_sha256: tips_sha256(&first.tips),
            policy_sha256: None,
        };
        let held = crate::policy_record::lock(&own, Duration::from_secs(5)).unwrap();
        let named = crate::policy_record::binding_value(&binding);
        crate::policy_record::append(&own, &held, &named).unwrap();
        let named = std::fs::read(&record).unwrap();
        let tips = ["e".repeat(40)];
        let other = json!({"v": VERSION, "kind": "baseline", "head": first.head, "tips_count": 1,
            "tips_sha256": tips_sha256(&tips), "tips": tips});
        let (other, cut) = (format!("{other}\n"), "{\"v\":1,\"ki\n");
        // (on disk the other of the two each time: what is refused is not looked up there)
        let on_disk = |text: &str| std::fs::write(own.join(FILE), text).unwrap();
        on_disk("");
        assert_eq!(read(Some(&text)), of(&text), "the history");
        for damaged in [
            format!("{text}{cut}"),
            format!("{cut}{text}"),
            cut.to_owned(),
        ] {
            assert_eq!(read(Some(&damaged)), of(&damaged), "damaged: {damaged:.40}");
        }
        on_disk(&text);
        for (how, snapshot) in [
            ("missing", None),
            ("empty", Some(String::new())),
            ("another first record", Some(other.clone())),
            (
                "another first record, damage after it",
                Some(format!("{other}{cut}")),
            ),
        ] {
            assert!(read(snapshot.as_deref()).is_err(), "{how}");
        }
        std::fs::write(&record, "{\"v\":1}\n").unwrap();
        for snapshot in [text.clone(), format!("{text}{cut}")] {
            // (refused before the ledger is asked for)
            let refused = extent_by(&own, || Ok(Some(snapshot.clone().into_bytes())));
            assert!(refused.is_err(), "no policy record to read");
        }
        std::fs::write(&record, &named).unwrap();
        // (the policy record was read before: that it goes meanwhile does not make this no history)
        let gone = extent_by(&own, || {
            std::fs::remove_file(&record).unwrap();
            Ok(None)
        });
        assert!(gone.is_err(), "THE POLICY RECORD was read after the ledger");
    }

    /// A ledger that loses its name while a writer waits for its lock gets no record: the writer is
    /// refused, also where a sound copy stands in its place, and neither file gets a byte (KI-489;
    /// Vesper's answer 39, point 4). The writer is known to wait by its descriptor, the one that
    /// appends: no clock decides.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_ledger_that_lost_its_name_while_its_lock_was_waited_for_gets_no_record() {
        use nix::fcntl::{Flock, FlockArg};
        let waits = |path: &Path| {
            (std::fs::read_dir("/proc/self/fd").unwrap().flatten()).any(|held| {
                let number = held.file_name();
                let flags = std::fs::read_to_string(Path::new("/proc/self/fdinfo").join(&number))
                    .unwrap_or_default();
                let flags = (flags.lines())
                    .find_map(|line| line.strip_prefix("flags:"))
                    .and_then(|octal| i32::from_str_radix(octal.trim(), 8).ok());
                std::fs::read_link(held.path()).is_ok_and(|there| there == path)
                    && flags.is_some_and(|flags| flags & nix::libc::O_APPEND != 0)
            })
        };
        for (how, copied) in [("taken away", false), ("a copy in its place", true)] {
            let (_scratch, own, text) = written(&format!("renamed-{copied}"));
            let own = own.canonicalize().unwrap();
            let (path, away) = (own.join(FILE), own.join("away"));
            let held = std::fs::File::open(&path).unwrap();
            let held = Flock::lock(held, FlockArg::LockExclusiveNonblock)
                .map_err(|(_, errno)| errno)
                .unwrap();
            let said = std::thread::scope(|threads| {
                let writer =
                    threads.spawn(|| append_check(&own, "n", 1, 0, None, Duration::from_secs(60)));
                while !waits(&path) && !writer.is_finished() {
                    std::thread::yield_now();
                }
                std::fs::rename(&path, &away).unwrap();
                if copied {
                    std::fs::write(&path, &text).unwrap();
                }
                drop(held);
                writer.join().unwrap()
            });
            assert_eq!(std::fs::read_to_string(&away).unwrap(), text, "{how}");
            assert_eq!(
                std::fs::read_to_string(&path).ok(),
                copied.then(|| text.clone()),
                "{how}"
            );
            let why = said.expect_err(how);
            assert!(why.contains("taken away or replaced"), "{how}: {why}");
        }
    }

    /// Release 0.11.1, ruling 4: every stop record of this build carries the digest of what the
    /// stop took the accepted policy from; a record of 0.11.0 has none and stays whole (N109);
    /// one that names it as anything but a digest refuses the ledger.
    #[test]
    fn the_policy_snapshot_is_written_read_and_optional() {
        let (_scratch, own, text) = written("snapshot");
        let stop = first(&text, "stop", |_| true);
        assert_eq!(
            stop["policy_snapshot_sha256"],
            json!("5".repeat(64)),
            "{stop}"
        );
        let mut old = stop.clone();
        old.as_object_mut()
            .unwrap()
            .remove("policy_snapshot_sha256");
        read_with(&own, &text, &old).unwrap_or_else(|e| panic!("a 0.11.0 record: {e}"));
        for wrong in [
            json!(1),
            json!(null),
            json!("5".repeat(63)),
            json!("G".repeat(64)),
        ] {
            let mut record = stop.clone();
            record["policy_snapshot_sha256"] = wrong.clone();
            assert!(read_with(&own, &text, &record).is_err(), "{wrong}");
        }
        // the digest names the baseline and the accepted digest, each or none
        let baseline = Baseline {
            tips: vec![ID.to_owned()],
            head: Some(ID.to_owned()),
        };
        let digests = [
            snapshot_sha256(None, None),
            snapshot_sha256(Some(&baseline), None),
            snapshot_sha256(Some(&baseline), Some(&"a".repeat(64))),
            snapshot_sha256(Some(&baseline), Some(&"b".repeat(64))),
        ];
        let distinct: std::collections::BTreeSet<&String> = digests.iter().collect();
        assert_eq!(distinct.len(), digests.len(), "{digests:?}");
    }

    /// Release 0.11.1, R10: a commit that only a pass took out of the frontier stays out only when
    /// a pass of it is sealed to an accepted digest, or has no seals (a commit that changes
    /// nothing); a fail or a hold keeps it out whatever its seals.
    #[test]
    fn a_pass_sealed_to_a_policy_that_was_never_accepted_is_judged_again() {
        let scratch = Scratch::new("ledger-unit-sealed-passes");
        let own = scratch.path().to_path_buf();
        let held = crate::policy_record::lock(&own, Duration::from_secs(5)).unwrap();
        let ids: Vec<String> = (1..=5).map(|n| format!("{n:040x}")).collect();
        let sealed = |policy: Option<&str>| {
            policy.map(|policy| Seals {
                policy: policy.to_owned(),
                patch: "b".repeat(64),
                ranker: "c".repeat(64),
                verdict: None,
            })
        };
        let unit = |id: &str, outcome: &'static str, class, policy: Option<&str>| Unit {
            name: Name::Commit(id.to_owned()),
            outcome,
            class,
            seals: sealed(policy),
            blocked: false,
        };
        let (accepted, other) = ("a".repeat(64), "f".repeat(64));
        let units = [
            unit(&ids[0], "pass", ReasonClass::Pass, Some(&accepted)),
            unit(&ids[1], "pass", ReasonClass::Pass, Some(&other)),
            unit(&ids[2], "pass", ReasonClass::Pass, None),
            unit(&ids[3], "pass", ReasonClass::Pass, Some(&other)),
            unit(&ids[3], "hold", ReasonClass::HoldRule, Some(&other)),
            unit(&ids[4], "pass", ReasonClass::Pass, Some(&other)),
            unit(&ids[4], "pass", ReasonClass::Pass, Some(&accepted)),
        ];
        append_stop(
            &own,
            "session-a",
            &units,
            &"5".repeat(64),
            Some(&held),
            WAIT,
        )
        .unwrap();
        let mut found = frontier(&own).unwrap();
        assert_eq!(found.judged.len(), 5, "{found:?}");
        found.passes_sealed_to(&std::collections::BTreeSet::from([accepted]));
        let out: Vec<&String> = ids.iter().filter(|id| found.judged.contains(*id)).collect();
        assert_eq!(out, vec![&ids[0], &ids[2], &ids[3], &ids[4]], "{found:?}");
    }

    /// Package RBASE (register KI-487; Vesper's answer 33, point 10): the look-up of a resumed
    /// session's earlier start, read from the end. Damage older than the start it finds hides none;
    /// damage after it may, and is no answer. What stands after the extent is not asked, and a
    /// ledger that does not begin with it is none of it. (What may be recorded beside a damaged
    /// ledger is package NOANS's.)
    #[test]
    fn damage_before_the_last_start_does_not_hide_it() {
        let scratch = Scratch::new("ledger-unit-extent");
        let own = scratch.path();
        let start = |session: &str, tree: &str, base: &str| {
            format!(
                "{}\n",
                json!({"v": 1, "kind": "start", "session": session_key(session), "worktree": tree, "base": base})
            )
        };
        let cut = "{\"v\":1,\"ki\n";
        let (first, second) = (start("a", "m", ID), start("b", "m", OTHER));
        let write = |text: &str| std::fs::write(own.join(FILE), text).unwrap();
        let within = |extent: &Extent| start_within(own, "s", "m", extent);
        let found = |base: &str| Ok(Some(base.to_owned()));
        assert_eq!(extent(own).unwrap(), Extent::empty(), "no ledger");
        assert_eq!(within(&Extent::empty()), Ok(None), "no ledger");

        write(&format!("{cut}{first}"));
        let older = extent(own).unwrap();
        assert_eq!((older.sound_bytes, within(&older)), (0, found(ID)));
        write(&format!("{cut}{first}{second}"));
        assert_eq!(within(&older), found(ID), "a start after the extent");
        assert_eq!(within(&extent(own).unwrap()), found(OTHER), "(control)");
        assert_eq!(within(&Extent::empty()), Ok(None), "none was there");

        write(&format!("{first}{cut}"));
        let hidden = extent(own).unwrap();
        assert_eq!(hidden.sound_bytes, first.len() as u64);
        assert_eq!(within(&hidden), Err(StartUnknown::Hidden), "it stands");
        let elsewhere = start("b", "0123456789abcdef", OTHER);
        for since in ["", elsewhere.as_str(), second.as_str(), cut] {
            write(&format!("{first}{since}"));
            let now = within(&hidden);
            assert_eq!(now, Err(StartUnknown::Hidden), "TAKEN OUT, then {since:?}");
        }
        for gone in ["", second.as_str()] {
            write(gone);
            assert_eq!(within(&hidden), Err(StartUnknown::Changed), "replaced");
        }
        write(&format!("{cut}{cut}"));
        let nothing = extent(own).unwrap();
        write("");
        assert_eq!(within(&nothing), Err(StartUnknown::Hidden), "none is left");

        write(first.trim_end());
        let open = extent(own).unwrap();
        assert_eq!(open.sound_bytes, open.bytes);
        write(&format!("{first}{second}"));
        assert_eq!(within(&open), found(ID), "its newline came after");
        write(&format!("{} {second}", first.trim_end()));
        assert_eq!(
            within(&open),
            Err(StartUnknown::Changed),
            "its line went on"
        );
        // (the session's own start is not an earlier one)
        write(&format!("{first}{}", start("s", "m", OTHER)));
        assert_eq!(within(&extent(own).unwrap()), found(ID));
    }

    /// Package RBASE (Vesper's answer 35, point 1): what is read of a ledger whose lock is not had,
    /// or that is not whole when it was read, is no extent of it and no answer of a look-up; with the
    /// lock had, at once or after an interruption (the controls), it is the ledger's bytes.
    #[test]
    fn a_ledger_read_without_its_lock_or_in_part_is_not_read() {
        use nix::errno::Errno;
        use nix::fcntl::{Flock, FlockArg};
        let scratch = Scratch::new("ledger-unit-lock");
        let own = scratch.path();
        let file = own.join(FILE);
        let line = "{\"v\":1,\"kind\":\"stop\"}\n";
        std::fs::write(&file, line).unwrap();
        let shared = |file| Flock::lock(file, FlockArg::LockSharedNonblock);
        let whole = Ok(Some(line.as_bytes().to_vec()));
        for (errno, words) in [
            (Errno::EWOULDBLOCK, "another hook held the ledger's lock"),
            (Errno::EINTR, "another hook held the ledger's lock"),
            (
                Errno::ENOLCK,
                "the ledger's lock could not be taken: ENOLCK",
            ),
            (Errno::EOPNOTSUPP, "the ledger's lock could not be taken: "),
            (
                Errno::ENOSYS,
                "the ledger's lock could not be taken: ENOSYS",
            ),
            (Errno::EIO, "the ledger's lock could not be taken: EIO"),
        ] {
            let read = whole_bytes_by(own, READ_WAIT, |file| Err((file, errno)));
            assert!(
                read.as_ref().is_err_and(|why| why.starts_with(words)),
                "{errno}: READ WITHOUT ITS LOCK: {read:?}"
            );
        }
        let mut asked = 0;
        let read = whole_bytes_by(own, WAIT, |file| {
            asked += 1;
            if asked == 1 {
                Err((file, Errno::EINTR))
            } else {
                shared(file)
            }
        });
        assert_eq!((read, asked), (whole.clone(), 2), "(control)");
        let writer = Flock::lock(std::fs::File::open(&file).unwrap(), FlockArg::LockExclusive);
        let writer = writer.map_err(|(_, errno)| errno).unwrap();
        assert!(extent(own).is_err(), "READ WITHOUT ITS LOCK");
        let empty = start_within(own, "s", "m", &Extent::empty());
        assert!(
            matches!(empty, Err(StartUnknown::Unreadable(_))),
            "{empty:?}"
        );
        drop(writer);
        assert_eq!(whole_bytes(own), whole, "(control)");
        assert_eq!(extent(own), Ok(Extent::of(line.as_bytes())), "(control)");
        // (what takes no lock: it grows past what is read, another is put at its name, it is gone)
        for what in ["grown", "another", "gone"] {
            let read = whole_bytes_by(own, WAIT, |held| {
                match what {
                    "grown" => {
                        let long = std::fs::File::options().append(true).open(&file).unwrap();
                        long.set_len(WHOLE + 1).unwrap();
                    }
                    "another" => {
                        std::fs::write(own.join("other"), line).unwrap();
                        std::fs::rename(own.join("other"), &file).unwrap();
                    }
                    _ => std::fs::remove_file(&file).unwrap(),
                }
                shared(held)
            });
            assert!(read.is_err(), "{what}: A PART READ AS THE WHOLE");
            std::fs::write(&file, line).unwrap();
        }
    }

    /// Package RBASE (Vesper's report 3, R2): the ledger's lock is had within the wait or not at all.
    /// One that comes after it, at the first call or at a later one, is let go and what stands there is
    /// not read; after a wait that is over none is asked for, whether or not it would be had. One had in
    /// time, at once or at a later call (the controls), is read under. No case races the wait: it is
    /// over before the call returns, or longer than any of them.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: the lock comes after the wait, which a sleep of the wait's length outlasts"
    )]
    fn a_ledger_lock_had_too_late_is_let_go() {
        use nix::errno::Errno;
        use nix::fcntl::{Flock, FlockArg};
        let scratch = Scratch::new("ledger-unit-late");
        let own = scratch.path();
        let file = own.join(FILE);
        let line = "{\"v\":1,\"kind\":\"stop\"}\n";
        std::fs::write(&file, line).unwrap();
        let shared = |file| Flock::lock(file, FlockArg::LockSharedNonblock);
        let whole = Ok(Some(line.as_bytes().to_vec()));
        let late = Err("the ledger's lock was not had in time".to_owned());
        let busy = Err("another hook held the ledger's lock".to_owned());
        let short = Duration::from_millis(5);
        // (the wait, the calls refused first and why, whether the lock comes only after the wait;
        // the answer, and the calls made)
        for (wait, refused, errno, slow, answer, calls) in [
            (WAIT, 0, Errno::EINTR, false, &whole, 1),
            (WAIT, 1, Errno::EINTR, false, &whole, 2),
            (WAIT, 3, Errno::EWOULDBLOCK, false, &whole, 4),
            (READ_WAIT, 0, Errno::EINTR, true, &late, 1),
            (Duration::ZERO, 0, Errno::EINTR, false, &late, 1),
            (short, 1, Errno::EWOULDBLOCK, false, &busy, 1),
            (short, 1, Errno::EINTR, false, &busy, 1),
        ] {
            let mut asked = 0;
            let read = whole_bytes_by(own, wait, |file| {
                asked += 1;
                if asked <= refused {
                    return Err((file, errno));
                }
                if slow {
                    std::thread::sleep(wait);
                }
                shared(file)
            });
            let row = format!("{wait:?}, {refused} refused, slow {slow}");
            assert_eq!(asked, calls, "{row}: ASKED AFTER THE WAIT, or not again");
            assert_eq!(&read, answer, "{row}: THE LOCK CAME LATE, or in time");
            let writer = std::fs::File::open(&file).unwrap();
            assert!(
                Flock::lock(writer, FlockArg::LockExclusiveNonblock).is_ok(),
                "{row}: THE LOCK IS KEPT"
            );
        }
    }
}
