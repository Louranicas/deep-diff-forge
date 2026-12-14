// KI454 CI-ONLY MEASUREMENT (investigation MAC3, register KI-454): never merged, never on a lane branch.
//! A trace of the council's descriptor door (`cli::start_without_inherited_descriptors`), written
//! only when `DDF_KI454_TRACE_DIR` names a directory. Only the CI-only workflow and the CI-only
//! measurement members set it. Each controller appends to its own file `<dir>/<pid>.txt`; nothing
//! is printed on stdout or stderr, so no test's output changes.
//!
//! `DDF_KI454_TRACE_LEVEL=minimal`: the door's own looks are recorded as it makes them (no extra
//! look), and extra looks are made only for a descriptor the door dropped (a duplicate that proves
//! it open) and for each kept one (its identity). Any other value, or
//! none: `full`, which adds five immediate retries per dropped descriptor, a sweep of
//! 3..=min(soft RLIMIT_NOFILE, 2048), a second listing and sweep just before the spawn with the
//! identity of every descriptor then open, and `lsof` at a refusal.
//!
//! `DDF_KI454_INJECT_FC_DROP=N` (only with the trace on; a first controller) and
//! `DDF_KI454_INJECT_RC_DROP=N` (a re-started one): the door's metadata look for N is answered
//! "not open" although it succeeded (Vesper's points 7, 8 and 9 in their controlled form).
//! Recorded as `injected=true` on the descriptor's line.
//!
//! No `unsafe`: identity comes from `symlink_metadata` of `/dev/fd/N` (the door's own look, an
//! `L:` identity, whose file type can be another process's under the shared-vnode race) and from
//! `fstat` and `F_GETFL` (and `F_GETPATH` on Apple) on a duplicate made by opening `/dev/fd/N`
//! (a `D:` identity, authoritative). The original descriptor's close-on-exec bit is not readable
//! without `unsafe` and is not needed: a descriptor that reached a child was not close-on-exec.
#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::restriction,
    clippy::cargo
)]

use std::cell::RefCell;
use std::io::Write as _;
use std::os::fd::RawFd;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

pub(crate) const DIR_VAR: &str = "DDF_KI454_TRACE_DIR";
const LEVEL_VAR: &str = "DDF_KI454_TRACE_LEVEL";
const INJECT_FC_VAR: &str = "DDF_KI454_INJECT_FC_DROP";
const INJECT_RC_VAR: &str = "DDF_KI454_INJECT_RC_DROP";
/// Set by a first controller (traced) in its restarted controller's environment: its own parent.
pub(crate) const TEST_PID_VAR: &str = "DDF_KI454_TEST_PID";

fn errno(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(n) => format!("err{n}"),
        None => format!("err:{:?}", e.kind()),
    }
}

fn kind(t: std::fs::FileType) -> &'static str {
    if t.is_fifo() {
        "fifo"
    } else if t.is_socket() {
        "sock"
    } else if t.is_file() {
        "reg"
    } else if t.is_dir() {
        "dir"
    } else if t.is_char_device() {
        "chr"
    } else if t.is_block_device() {
        "blk"
    } else if t.is_symlink() {
        "lnk"
    } else {
        "other"
    }
}

fn meta_id(m: &std::fs::Metadata) -> String {
    format!(
        "{}/dev={}/ino={}/mode={:o}",
        kind(m.file_type()),
        m.dev(),
        m.ino(),
        m.mode()
    )
}

fn lstat_id(fd: RawFd) -> Result<String, String> {
    Path::new(&format!("/dev/fd/{fd}"))
        .symlink_metadata()
        .map(|m| format!("L:{}", meta_id(&m)))
        .map_err(|e| errno(&e))
}

#[cfg(target_vendor = "apple")]
fn getpath(file: &std::fs::File) -> String {
    let mut path = PathBuf::new();
    match nix::fcntl::fcntl(file, nix::fcntl::FcntlArg::F_GETPATH(&mut path)) {
        // No space in a field: a space would end it for the summary script.
        Ok(_) => path.display().to_string().replace(' ', "%20"),
        Err(e) => format!("err{}", e as i32),
    }
}
#[cfg(not(target_vendor = "apple"))]
fn getpath(_file: &std::fs::File) -> String {
    "n/a".into()
}

/// A duplicate of descriptor `fd` made by opening `/dev/fd/N` (read, else write; on macOS this
/// duplicates the descriptor), and the identity of what it refers to. Success proves `fd` open.
fn dup_id(fd: RawFd) -> Result<String, String> {
    let path = format!("/dev/fd/{fd}");
    let (how, file) = match std::fs::File::open(&path) {
        Ok(file) => ("r", file),
        Err(read_err) => match std::fs::OpenOptions::new().write(true).open(&path) {
            Ok(file) => ("w", file),
            Err(write_err) => return Err(format!("{}|{}", errno(&read_err), errno(&write_err))),
        },
    };
    let meta = file
        .metadata()
        .map(|m| meta_id(&m))
        .unwrap_or_else(|e| errno(&e));
    let fl = nix::fcntl::fcntl(&file, nix::fcntl::FcntlArg::F_GETFL)
        .map(|v| format!("{v:#x}"))
        .unwrap_or_else(|e| format!("err{}", e as i32));
    Ok(format!("D:{meta}/fl={fl}/open={how}/path={}", getpath(&file)))
}

fn rlimit() -> (String, RawFd) {
    match nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_NOFILE) {
        Ok((soft, hard)) => (
            format!("{soft}/{hard}"),
            RawFd::try_from(soft.min(2048)).unwrap_or(2048).saturating_sub(1),
        ),
        Err(e) => (format!("err{}", e as i32), 1023),
    }
}

fn list(numbers: &[RawFd]) -> String {
    let items: Vec<String> = numbers.iter().map(ToString::to_string).collect();
    format!("[{}]", items.join(","))
}

fn now_us() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros())
        .unwrap_or(0)
}

/// The raw listing of `/dev/fd`: every item in order (`ERRn` for an item error) and the numbers.
fn raw_listing() -> (Vec<String>, Vec<RawFd>) {
    let mut raw = Vec::new();
    match std::fs::read_dir("/dev/fd") {
        Err(e) => raw.push(format!("OPENDIR-{}", errno(&e))),
        Ok(entries) => {
            for item in entries {
                raw.push(match item {
                    Ok(entry) => entry.file_name().to_string_lossy().into_owned(),
                    Err(e) => format!("ERR{}", errno(&e)),
                });
            }
        }
    }
    let listed = raw.iter().filter_map(|n| n.parse().ok()).collect();
    (raw, listed)
}

/// Numbers in 3..=max open now: by `lstat` of `/dev/fd/N`, else by a duplicate (a lost race does
/// not hide an open descriptor from the sweep).
fn sweep(max: RawFd) -> Vec<RawFd> {
    (3..=max)
        .filter(|n| lstat_id(*n).is_ok() || dup_id(*n).is_ok())
        .collect()
}

pub(crate) struct Trace {
    dir: PathBuf,
    full: bool,
    role: &'static str,
    pid: u32,
    inject: Option<RawFd>,
    lines: Vec<String>,
    raw: Vec<String>,
    looks: Vec<(RawFd, Result<String, String>)>,
    listed: Vec<RawFd>,
    present_at_start: Vec<RawFd>,
    dropped_live: Vec<(RawFd, String)>,
    sweep_max: RawFd,
}

impl Trace {
    /// `None` unless `DDF_KI454_TRACE_DIR` is set and not empty.
    pub(crate) fn begin(role: &'static str) -> Option<Self> {
        let dir = std::env::var_os(DIR_VAR).filter(|v| !v.is_empty())?;
        let full = std::env::var_os(LEVEL_VAR).map_or(true, |v| v != "minimal");
        let inject = std::env::var(if role == "first" {
            INJECT_FC_VAR
        } else {
            INJECT_RC_VAR
        })
        .ok()
        .and_then(|v| v.parse().ok());
        Some(Self {
            dir: PathBuf::from(dir),
            full,
            role,
            pid: std::process::id(),
            inject,
            lines: Vec::new(),
            raw: Vec::new(),
            looks: Vec::new(),
            listed: Vec::new(),
            present_at_start: Vec::new(),
            dropped_live: Vec::new(),
            sweep_max: 1023,
        })
    }

    fn push(&mut self, what: &str, rest: String) {
        let line = format!(
            "KI454-MEASURE {what} role={} pid={} t_us={} {rest}",
            self.role,
            self.pid,
            now_us()
        );
        self.lines.push(line);
    }

    fn write(&mut self) {
        if self.lines.is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(&self.dir);
        let path = self.dir.join(format!("{}.txt", self.pid));
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let mut text = self.lines.join("\n");
            text.push('\n');
            let _ = file.write_all(text.as_bytes());
        }
        self.lines.clear();
    }

    /// The door's decision, made by the same `cli::select_inherited` as without the trace, with
    /// each directory item and each metadata look recorded as the door makes it.
    pub(crate) fn inherited_descriptors(&mut self) -> std::io::Result<Vec<RawFd>> {
        let raw = RefCell::new(Vec::new());
        let looks = RefCell::new(Vec::new());
        let inject = self.inject;
        let entries = match std::fs::read_dir("/dev/fd") {
            Ok(entries) => entries,
            Err(e) => {
                self.push("door", format!("opendir={}", errno(&e)));
                self.write();
                return Err(e);
            }
        };
        let kept = crate::cli::select_inherited(
            entries
                .map(|entry| entry.map(|entry| entry.file_name()))
                .inspect(|item| {
                    raw.borrow_mut().push(match item {
                        Ok(name) => name.to_string_lossy().into_owned(),
                        Err(e) => format!("ERR{}", errno(e)),
                    });
                }),
            |fd| {
                let look = Path::new(&format!("/dev/fd/{fd}")).symlink_metadata();
                looks.borrow_mut().push((
                    fd,
                    look.as_ref()
                        .map(|m| format!("L:{}", meta_id(m)))
                        .map_err(|e| errno(e)),
                ));
                if inject == Some(fd) && look.is_ok() {
                    return Err(std::io::Error::from_raw_os_error(9));
                }
                look.map(|_| ())
            },
        );
        self.raw = raw.into_inner();
        self.looks = looks.into_inner();
        self.listed = self.raw.iter().filter_map(|n| n.parse().ok()).collect();
        Ok(kept)
    }

    /// After the door's decision: the header, one line per descriptor the door looked at, and (full)
    /// the sweep. A dropped descriptor gets a duplicate: success proves it was open.
    pub(crate) fn after_decision(&mut self, kept: &[RawFd]) {
        let (limits, max) = rlimit();
        self.sweep_max = max;
        let mut fd_lines = Vec::new();
        let mut dropped = Vec::new();
        let mut dropped_live = Vec::new();
        for (fd, look) in self.looks.clone() {
            let injected = self.inject == Some(fd) && look.is_ok();
            let is_kept = kept.contains(&fd);
            let mut retries = Vec::new();
            let dup;
            if !is_kept {
                dropped.push(fd);
                if self.full {
                    for _ in 0..5 {
                        retries.push(lstat_id(fd).unwrap_or_else(|e| e));
                    }
                }
                match dup_id(fd) {
                    Ok(id) => {
                        dup = id.clone();
                        dropped_live.push((fd, id));
                    }
                    Err(e) => dup = e,
                }
            } else {
                // A kept descriptor's identity, in every level: the link to what the re-started
                // controller or a child holds is the identity, not the number (Vesper's point 4).
                dup = dup_id(fd).unwrap_or_else(|e| e);
            }
            fd_lines.push(format!(
                "fd={fd} first={} product={} injected={injected} retries=[{}] dup={dup}",
                look.unwrap_or_else(|e| e),
                if is_kept { "kept" } else { "dropped" },
                retries.join(",")
            ));
        }
        let readdir_errors: Vec<&str> = self
            .raw
            .iter()
            .filter(|n| n.starts_with("ERR"))
            .map(String::as_str)
            .collect();
        let header = format!(
            "level={} ppid={} by={} test_pid={} rlimit={limits} raw=[{}] readdir_err={} listed={} kept={} dropped={} dropped_live={} injected={}",
            if self.full { "full" } else { "minimal" },
            nix::unistd::getppid(),
            std::env::var(crate::cli::RESTARTED_BY).unwrap_or_else(|_| "-".into()),
            std::env::var(TEST_PID_VAR).unwrap_or_else(|_| "-".into()),
            self.raw.join(","),
            if readdir_errors.is_empty() {
                "none".to_owned()
            } else {
                format!("[{}]", readdir_errors.join(","))
            },
            list(&self.listed),
            list(kept),
            list(&dropped),
            list(&dropped_live.iter().map(|(fd, _)| *fd).collect::<Vec<_>>()),
            self.inject.map_or_else(|| "-".to_owned(), |n| n.to_string()),
        );
        self.push("door", header);
        for line in fd_lines {
            self.push("fd", line);
        }
        self.dropped_live = dropped_live;
        if self.full {
            let present = sweep(self.sweep_max);
            let unlisted: Vec<String> = present
                .iter()
                .filter(|n| !self.listed.contains(n))
                .map(|n| format!("{n}:{}", dup_id(*n).unwrap_or_else(|e| e)))
                .collect();
            self.push(
                "sweep",
                format!(
                    "max={} present={} unlisted_present=[{}]",
                    self.sweep_max,
                    list(&present),
                    unlisted.join(";")
                ),
            );
            let mut start = present;
            start.extend(self.listed.iter().copied().filter(|n| *n > 2));
            start.sort_unstable();
            start.dedup();
            self.present_at_start = start;
        }
    }

    /// A first controller whose door kept nothing goes on without a re-start.
    pub(crate) fn first_goes_on(&mut self) {
        if !self.dropped_live.is_empty() {
            let ids: Vec<String> = self
                .dropped_live
                .iter()
                .map(|(fd, id)| format!("{fd}:{id}"))
                .collect();
            self.push(
                "FAIL-OPEN",
                format!(
                    "path=first restart=no fds=[{}] (the door kept nothing; this controller goes on holding them)",
                    ids.join(";")
                ),
            );
        }
        self.push("decision", "first=goes-on-without-restart".into());
        self.write();
    }

    /// The restarted controller: it refuses when it kept anything; else it goes on.
    pub(crate) fn restarted_outcome(&mut self, kept: &[RawFd], starter: &std::ffi::OsStr) {
        let by = starter.to_string_lossy().into_owned();
        if !kept.is_empty() {
            self.push("REFUSE", format!("by={by} kept={}", list(kept)));
            if self.full {
                self.lsof(kept, &by);
            }
        } else if !self.dropped_live.is_empty() {
            let ids: Vec<String> = self
                .dropped_live
                .iter()
                .map(|(fd, id)| format!("{fd}:{id}"))
                .collect();
            self.push(
                "FAIL-OPEN",
                format!(
                    "path=restarted by={by} fds=[{}] (the door kept nothing; this controller goes on holding them)",
                    ids.join(";")
                ),
            );
        } else {
            self.push("decision", format!("restarted=clean by={by}"));
        }
        self.write();
    }

    /// A first controller just before its `posix_spawn`: what it closes, what it dropped though
    /// open, and (full) the listing and sweep again with the identity of every open descriptor.
    pub(crate) fn prespawn(&mut self, closes: &[RawFd]) {
        if !self.dropped_live.is_empty() {
            let ids: Vec<String> = self
                .dropped_live
                .iter()
                .map(|(fd, id)| format!("{fd}:{id}"))
                .collect();
            self.push(
                "PARTIAL",
                format!(
                    "closes={} dropped_live=[{}] (re-starts but leaves these open)",
                    list(closes),
                    ids.join(";")
                ),
            );
        }
        let mut rest = format!("closes={}", list(closes));
        if self.full {
            let (raw, listed) = raw_listing();
            let mut now = sweep(self.sweep_max);
            now.extend(listed.iter().copied().filter(|n| *n > 2));
            now.sort_unstable();
            now.dedup();
            let new: Vec<RawFd> = now
                .iter()
                .copied()
                .filter(|n| !self.present_at_start.contains(n))
                .collect();
            let ids: Vec<String> = now
                .iter()
                .map(|n| format!("{n}:{}", dup_id(*n).unwrap_or_else(|e| e)))
                .collect();
            rest.push_str(&format!(
                " raw=[{}] present={} prespawn_new={} ids=[{}]",
                raw.join(","),
                list(&now),
                list(&new),
                ids.join(";")
            ));
        }
        self.push("prespawn", rest);
        self.write();
    }

    pub(crate) fn spawned(&mut self, result: Result<i32, i32>) {
        match result {
            Ok(child) => self.push("spawned", format!("child={child}")),
            Err(e) => self.push("spawned", format!("spawn_err=err{e}")),
        }
        self.write();
    }

    /// `lsof` of this controller, its first controller and the test process, for the kept numbers.
    fn lsof(&mut self, kept: &[RawFd], by: &str) {
        let numbers = kept
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let test_pid = std::env::var(TEST_PID_VAR).unwrap_or_default();
        let me = self.pid.to_string();
        for (who, target, select) in [
            ("self", me.as_str(), "0-2047"),
            ("first", by, numbers.as_str()),
            ("test", test_pid.as_str(), numbers.as_str()),
        ] {
            if target.is_empty() {
                continue;
            }
            let out = std::process::Command::new("/usr/sbin/lsof")
                .args(["-nP", "-a", "-d", select, "-p", target])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output();
            match out {
                Ok(out) => {
                    for line in String::from_utf8_lossy(&out.stdout).lines().take(60) {
                        self.push("lsof", format!("who={who} target={target} | {line}"));
                    }
                }
                Err(e) => self.push("lsof", format!("who={who} target={target} err={}", errno(&e))),
            }
        }
    }
}
