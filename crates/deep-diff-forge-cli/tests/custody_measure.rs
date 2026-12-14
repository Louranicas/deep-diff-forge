//! CI-ONLY MEASUREMENT (lane PDOOR, PLAN-2 for package CUSTODY, KI-465). Not for merge.
//!
//! Records, on each hosted runner, whether Vesper's O4 custody topology (answer 5, section 2)
//! can be built there with the safe `nix` surface, and what a stop leaves behind with it and
//! without it. Every result is a line that starts `CUSTODY-MEASURE`; nothing here can fail the
//! run: `main` returns success whatever it measures. A target without a test harness, so that
//! the custodian is a single-threaded process (`unshare(CLONE_NEWUSER)` refuses a threaded one).
//!
//! Roles of this same binary (argv\[1\]): `custodian MODE -- PROGRAM…`, `init PARENT FD PDEATH --
//! PROGRAM…`, `controller -- PROGRAM…`; with any other first argument it is the driver.
#[cfg(not(target_os = "linux"))]
fn main() {
    println!(
        "CUSTODY-MEASURE os={} facility=none (no user or PID namespaces on this system)",
        std::env::consts::OS
    );
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    linux::main()
}

#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "a CI-only measurement: it starts itself and stand-ins, waits under its own bounds, and reads the clock"
)]
mod linux {
    use std::ffi::{CString, OsString};
    use std::fs::{self, File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, ExitCode, Stdio};
    use std::time::{Duration, Instant};

    use nix::fcntl::OFlag;
    use nix::sched::{CloneFlags, unshare};
    use nix::spawn::{PosixSpawnAttr, PosixSpawnFileActions, posix_spawn};
    use nix::sys::prctl::set_pdeathsig;
    use nix::sys::signal::{Signal, kill, killpg, raise};
    use nix::sys::wait::{WaitStatus, waitpid};
    use nix::unistd::{Pid, getegid, geteuid, pipe2};

    fn status_field(name: &str) -> String {
        let text = fs::read_to_string("/proc/self/status").unwrap_or_default();
        text.lines()
            .find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix(':')))
            .map_or_else(|| String::from("?"), |v| v.trim().replace('\t', " "))
    }

    fn proc_pid() -> String {
        fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|s| s.split(' ').next().map(str::to_owned))
            .unwrap_or_else(|| String::from("?"))
    }

    fn refuse(what: &str, detail: &str) -> ExitCode {
        eprintln!("CUSTODY-REFUSED {what}: {detail}");
        ExitCode::from(71)
    }

    fn cstrings(items: impl IntoIterator<Item = OsString>) -> Vec<CString> {
        items
            .into_iter()
            .filter_map(|s| CString::new(s.into_vec()).ok())
            .collect()
    }

    fn env_now() -> Vec<CString> {
        cstrings(std::env::vars_os().map(|(mut k, v)| {
            k.push("=");
            k.push(v);
            k
        }))
    }

    /// Start this same binary through a held handle on its executable, never by name.
    fn spawn_self(
        args: Vec<OsString>,
        pass: Option<i32>,
        close: &[i32],
    ) -> Result<(Pid, File), String> {
        let exe = File::open("/proc/self/exe").map_err(|e| format!("open /proc/self/exe: {e}"))?;
        let path = format!("/proc/thread-self/fd/{}", exe.as_raw_fd());
        let mut actions = PosixSpawnFileActions::init().map_err(|e| e.to_string())?;
        if let Some(fd) = pass {
            actions.add_dup2(fd, fd).map_err(|e| e.to_string())?;
        }
        for fd in close {
            actions.add_close(*fd).map_err(|e| e.to_string())?;
        }
        let attr = PosixSpawnAttr::init().map_err(|e| e.to_string())?;
        let pid = posix_spawn(path.as_str(), &actions, &attr, &cstrings(args), &env_now())
            .map_err(|e| format!("posix_spawn {path}: {e}"))?;
        Ok((pid, exe))
    }

    fn wait_for(child: Pid, reap_others: bool) -> WaitStatus {
        loop {
            match waitpid(if reap_others { None } else { Some(child) }, None) {
                Ok(ws @ (WaitStatus::Exited(..) | WaitStatus::Signaled(..)))
                    if ws.pid() == Some(child) =>
                {
                    return ws;
                }
                Ok(_) | Err(nix::errno::Errno::EINTR) => {}
                Err(_) => return WaitStatus::Exited(child, 70),
            }
        }
    }

    fn describe(ws: WaitStatus) -> String {
        match ws {
            WaitStatus::Exited(_, c) => format!("exit {c}"),
            WaitStatus::Signaled(_, s, _) => format!("signal {}", s as i32),
            other => format!("other {other:?}"),
        }
    }

    fn mirror(how: &str) -> ExitCode {
        let mut parts = how.split_whitespace();
        match (
            parts.next(),
            parts.next().and_then(|n| n.parse::<i32>().ok()),
        ) {
            (Some("exit"), Some(code)) => ExitCode::from(u8::try_from(code).unwrap_or(70)),
            (Some("signal"), Some(n)) => {
                if let Ok(sig) = Signal::try_from(n) {
                    let _ = raise(sig);
                }
                ExitCode::from(u8::try_from(128 + n).unwrap_or(70))
            }
            _ => ExitCode::from(70),
        }
    }

    fn custodian(mode: &str, program: &[OsString]) -> ExitCode {
        let (uid, gid) = (geteuid(), getegid());
        if mode == "ns" {
            if let Err(e) = unshare(CloneFlags::CLONE_NEWUSER | CloneFlags::CLONE_NEWPID) {
                return refuse(
                    "unshare(CLONE_NEWUSER|CLONE_NEWPID)",
                    &format!("{e} ({})", e as i32),
                );
            }
            for (file, text) in [
                ("/proc/self/setgroups", String::from("deny")),
                ("/proc/self/uid_map", format!("{uid} {uid} 1\n")),
                ("/proc/self/gid_map", format!("{gid} {gid} 1\n")),
            ] {
                if let Err(e) = fs::write(file, text.as_bytes()) {
                    return refuse(&format!("write {file}"), &e.to_string());
                }
            }
        }
        let me = proc_pid();
        let Ok((read_end, write_end)) = pipe2(OFlag::O_CLOEXEC) else {
            return refuse("pipe2", "");
        };
        let target = write_end.as_raw_fd();
        let mut args: Vec<OsString> = vec![
            "custody-init".into(),
            "init".into(),
            me.into(),
            target.to_string().into(),
            "--".into(),
        ];
        args.extend(program.iter().cloned());
        let spawned = spawn_self(args, Some(target), &[]);
        drop(write_end);
        let (child, _exe) = match spawned {
            Ok(v) => v,
            Err(e) => return refuse("spawn init", &e),
        };
        let mut status = String::new();
        let _ = File::from(read_end).read_to_string(&mut status);
        match wait_for(child, false) {
            WaitStatus::Exited(_, 0) => mirror(status.trim()),
            other => {
                eprintln!(
                    "CUSTODY: the namespace init ended as {} (fail closed)",
                    describe(other)
                );
                ExitCode::from(70)
            }
        }
    }

    fn init(parent: &str, status_fd: &str, program: &[OsString]) -> ExitCode {
        if let Err(e) = set_pdeathsig(Signal::SIGKILL) {
            return refuse("prctl(PR_SET_PDEATHSIG)", &e.to_string());
        }
        let ppid = status_field("PPid");
        if ppid != parent {
            return refuse(
                "parent check",
                &format!("parent {parent} gone (PPid {ppid})"),
            );
        }
        let Ok(fd) = status_fd.parse::<i32>() else {
            return refuse("status fd", status_fd);
        };
        let Ok(mut status) = OpenOptions::new()
            .write(true)
            .open(format!("/proc/self/fd/{fd}"))
        else {
            return refuse("reopen status fd", "");
        };
        let mut args: Vec<OsString> = vec![
            "custody-controller".into(),
            "controller".into(),
            "--".into(),
        ];
        args.extend(program.iter().cloned());
        let (child, _exe) = match spawn_self(args, None, &[fd]) {
            Ok(v) => v,
            Err(e) => return refuse("spawn controller", &e),
        };
        let ended = wait_for(child, true);
        let _ = writeln!(status, "{}", describe(ended));
        ExitCode::SUCCESS
    }

    fn controller(program: &[OsString]) -> ExitCode {
        let Some((first, rest)) = program.split_first() else {
            return refuse("controller", "no program");
        };
        match Command::new(first).args(rest).status() {
            Ok(s) => s.code().map_or_else(
                || mirror(&format!("signal {}", s.signal().unwrap_or(0))),
                |c| mirror(&format!("exit {c}")),
            ),
            Err(e) => refuse("start program", &e.to_string()),
        }
    }

    // ---------------------------------------------------------------- driver

    fn stat_of(pid: i32) -> Option<(String, String)> {
        let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest: Vec<&str> = s[s.rfind(')')? + 2..].split(' ').collect();
        Some((rest.first()?.to_string(), rest.get(19)?.to_string()))
    }

    fn scan(token: &str) -> Vec<(String, i32, String)> {
        let mut found = Vec::new();
        let Ok(dir) = fs::read_dir("/proc") else {
            return found;
        };
        for entry in dir.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
                continue;
            };
            let Ok(raw) = fs::read(format!("/proc/{pid}/cmdline")) else {
                continue;
            };
            let argv: Vec<String> = raw
                .split(|b| *b == 0)
                .filter(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect();
            if !argv.iter().any(|a| a.contains(token)) {
                continue;
            }
            let role = match argv.first().map(String::as_str) {
                Some("sleep") => match argv.get(1).and_then(|a| a.rsplit('.').next()) {
                    Some("0") => "child",
                    Some("1") => "gc-samegroup",
                    Some("2") => "gc-setsid",
                    Some("3") => "gc-doublefork",
                    _ => "sleep",
                },
                Some("custody-init") => "init",
                Some("custody-controller") => "controller",
                _ if argv.get(1).map(String::as_str) == Some("custodian") => "custodian",
                _ => "shell",
            };
            if let Some((_, start)) = stat_of(pid) {
                found.push((role.to_owned(), pid, start));
            }
        }
        found
    }

    fn alive(pid: i32, start: &str) -> bool {
        stat_of(pid).is_some_and(|(state, s)| s == start && state != "Z")
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one measured case read top to bottom: start, stop, window, census, cleanup"
    )]
    fn case(exe: &std::path::Path, os: &str, mode: &str, stop: &str, n: u32) {
        let token = format!("{}{n:03}", 4_000 + std::process::id() % 5_000);
        let script = if stop == "normal" {
            format!(
                "sleep {token}.1 & setsid sleep {token}.2 & ( sleep {token}.3 & ) ; sleep 0.3; exit 7"
            )
        } else {
            format!(
                "sleep {token}.1 & setsid sleep {token}.2 & ( sleep {token}.3 & ) ; exec sleep {token}.0"
            )
        };
        let child = Command::new(exe)
            .args(["custodian", mode, "--", "sh", "-c", &script, "sh"])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let Ok(mut child) = child else {
            println!("CUSTODY-MEASURE os={os} mode={mode} stop={stop} start-failed");
            return;
        };
        let custodian = i32::try_from(child.id()).unwrap_or(0);
        let mut want: Vec<&str> = vec![
            "init",
            "controller",
            "gc-samegroup",
            "gc-setsid",
            "gc-doublefork",
        ];
        if stop != "normal" {
            want.push("child");
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut tree = scan(&token);
        while Instant::now() < deadline {
            tree = scan(&token);
            if want.iter().all(|w| tree.iter().any(|(r, _, _)| r == w)) {
                break;
            }
            if let Ok(Some(_)) = child.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid_of = |role: &str| {
            tree.iter()
                .find(|(r, _, _)| r == role)
                .map(|(_, p, _)| Pid::from_raw(*p))
        };
        let sent = match stop {
            "custodian-kill" => kill(Pid::from_raw(custodian), Signal::SIGKILL).is_ok(),
            "init-kill" => pid_of("init").is_some_and(|p| kill(p, Signal::SIGKILL).is_ok()),
            "controller-kill" => {
                pid_of("controller").is_some_and(|p| kill(p, Signal::SIGKILL).is_ok())
            }
            "group-int" => killpg(Pid::from_raw(custodian), Signal::SIGINT).is_ok(),
            "parent-term" => kill(Pid::from_raw(custodian), Signal::SIGTERM).is_ok(),
            "usr1" => pid_of("controller").is_some_and(|p| kill(p, Signal::SIGUSR1).is_ok()),
            _ => true,
        };
        let stopped = Instant::now();
        let bound = if stop == "normal" {
            Duration::from_secs(10)
        } else {
            Duration::from_secs(2)
        };
        let mut ended = None;
        while Instant::now() < stopped + bound {
            if let Ok(Some(s)) = child.try_wait() {
                ended = Some(s);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let from = Instant::now();
        let window = if stop == "normal" { from } else { stopped };
        while Instant::now() < window + Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let survivors: Vec<String> = tree
            .iter()
            .filter(|(r, p, s)| r != "custodian" && alive(*p, s))
            .map(|(r, _, _)| r.clone())
            .collect();
        for (r, p, s) in &tree {
            if r != "custodian" && alive(*p, s) {
                let _ = kill(Pid::from_raw(*p), Signal::SIGKILL);
            }
        }
        if ended.is_none() {
            let _ = child.kill();
        }
        let status = child.wait().ok();
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let found: Vec<&str> = tree.iter().map(|(r, _, _)| r.as_str()).collect();
        println!(
            "CUSTODY-MEASURE os={os} mode={mode} stop={stop} signal-sent={sent} custodian={} ended-within-bound={} found=[{}] survivors-at-2s={} [{}] stderr={:?}",
            status.map_or_else(|| "?".into(), |s| format!("{s:?}")),
            ended.is_some(),
            found.join(","),
            survivors.len(),
            survivors.join(","),
            err.trim(),
        );
    }

    fn read(path: &str) -> String {
        fs::read_to_string(path).map_or_else(
            |e| format!("absent ({})", e.kind()),
            |s| s.trim().to_owned(),
        )
    }

    fn driver() -> ExitCode {
        let os_release = read("/etc/os-release");
        let pretty = os_release
            .lines()
            .find_map(|l| l.strip_prefix("PRETTY_NAME="))
            .unwrap_or("?")
            .trim_matches('"')
            .to_owned();
        let os = format!("linux-{}", std::env::consts::ARCH);
        println!(
            "CUSTODY-MEASURE os={os} distro={pretty:?} kernel={} uid={} uid_map={:?} max_user_namespaces={} max_pid_namespaces={} unprivileged_userns_clone={} apparmor_restrict_unprivileged_userns={} container={:?} nix=0.32.0",
            read("/proc/sys/kernel/osrelease"),
            geteuid(),
            read("/proc/self/uid_map"),
            read("/proc/sys/user/max_user_namespaces"),
            read("/proc/sys/user/max_pid_namespaces"),
            read("/proc/sys/kernel/unprivileged_userns_clone"),
            read("/proc/sys/kernel/apparmor_restrict_unprivileged_userns"),
            std::env::var_os("container"),
        );
        let Ok(exe) = std::env::current_exe() else {
            println!("CUSTODY-MEASURE os={os} no-current-exe");
            return ExitCode::SUCCESS;
        };
        let mut n = 0;
        for mode in ["ns", "nons"] {
            for stop in [
                "custodian-kill",
                "init-kill",
                "controller-kill",
                "group-int",
                "parent-term",
                "normal",
                "usr1",
            ] {
                n += 1;
                case(&exe, &os, mode, stop, n);
            }
        }
        // The custodian that only reports the identity it sees inside the namespace.
        let probe = Command::new(&exe)
            .args(["custodian", "ns", "--", "sh", "-c", "grep -E '^(NSpid|NSpgid)' /proc/self/status | tr '\\n\\t' '  '; echo \"uid_map=$(tr -s ' ' < /proc/self/uid_map)\""])
            .stdin(Stdio::null())
            .output();
        if let Ok(out) = probe {
            println!(
                "CUSTODY-MEASURE os={os} inside: status={:?} stdout={:?} stderr={:?}",
                out.status,
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        ExitCode::SUCCESS
    }

    pub(super) fn main() -> ExitCode {
        let args: Vec<OsString> = std::env::args_os().collect();
        let word = |i: usize| {
            args.get(i)
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned()
        };
        let dash = args.iter().position(|a| a == "--").unwrap_or(args.len());
        let program: Vec<OsString> = args.iter().skip(dash + 1).cloned().collect();
        match word(1).as_str() {
            "custodian" => custodian(&word(2), &program),
            "init" => init(&word(2), &word(3), &program),
            "controller" => controller(&program),
            _ => driver(),
        }
    }
}
