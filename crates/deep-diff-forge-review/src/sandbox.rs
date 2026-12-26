// Review council: Rootless Podman sandbox for quality gates; candidate code never runs with the controller's authority.
// Design/status: docs/REVIEW_COUNCIL.md#gate-sandbox
//! Gate commands execute inside a rootless Podman container (measured before every gate command
//! and refused otherwise, [`Sandbox::rootless`]; on Linux only, KI-342): no network, read-only root, all capabilities
//! dropped, `no-new-privileges`, a keep-id user namespace and no host home mounts. The candidate source,
//! the vendored dependencies and the Cargo home are mounted read-only; only the job's own scratch
//! directory is writable, so a gate cannot read agent credentials, write controller evidence or change
//! the bytes it is measured on. Podman's client can exit while conmon keeps a container running, so the
//! controller removes it by name and proves it gone before reading anything the container could write.
use crate::{Result, ReviewFailure, require};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::{
    path::Path,
    process::{Command, ExitStatus, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// Container-side root of a job's private, writable scratch directory.
pub(crate) const WORK: &str = "/work";
/// Container-side read-only mount of the job's copy of the sealed snapshot; gates run here.
const SOURCE: &str = "/src";
const VENDOR: &str = "/vendor";
/// Container-side read-only mount of the job's controller-written Cargo home.
pub(crate) const CARGO_HOME: &str = "/cargo-home";
/// The fuzz gate's tmpfs, relative to the source root. cargo-fuzz creates `fuzz/artifacts/<target>`
/// even when `-artifact_prefix` points elsewhere. Admission refuses any sealed path under it.
pub(crate) const FUZZ_ARTIFACTS: &str = "fuzz/artifacts";
/// The image's stable toolchain (review-policy/sandbox/Containerfile). Set for every job so a
/// `rust-toolchain(.toml)` file can never select a toolchain; an explicit `+nightly` still wins.
const STABLE_TOOLCHAIN: &str = "1.99.1";
/// Bound on each runtime control command (`image inspect`, `rm`, `container exists`).
const CONTROL_DEADLINE: Duration = Duration::from_secs(30);

/// The variables that send a Podman client to a remote service (Podman's documentation).
const REMOTE_VARIABLES: [&str; 2] = ["CONTAINER_HOST", "CONTAINER_CONNECTION"];
/// Podman's global flags that select a remote service, as a word or before `=`.
const REMOTE_FLAGS: [&str; 5] = ["--remote", "-r", "--url", "--connection", "-c"];
/// The runtime named by `DDF_COUNCIL_PODMAN` (or found on `PATH`) is trusted: the controller
/// believes its answers and does not establish that the Podman service is local. What it can
/// refuse is Podman's documented remote selectors (lane CN round 2, row 4): a set
/// `CONTAINER_HOST` or `CONTAINER_CONNECTION`, a remote flag among the runtime's words, or a
/// program named `podman-remote`.
fn refuse_remote_selectors(runtime: &[String], set: &[&str]) -> Result<()> {
    let flag = runtime.iter().skip(1).find(|word| {
        REMOTE_FLAGS.iter().any(|flag| {
            word.as_str() == *flag
                || word
                    .strip_prefix(*flag)
                    .is_some_and(|rest| rest.starts_with('='))
        })
    });
    let program = runtime.iter().find(|word| {
        Path::new(word.as_str())
            .file_name()
            .is_some_and(|name| name == "podman-remote")
    });
    let selector = set
        .first()
        .map(|name| format!("{name} is set"))
        .or_else(|| flag.map(|word| format!("DDF_COUNCIL_PODMAN holds {word}")))
        .or_else(|| program.map(|word| format!("DDF_COUNCIL_PODMAN names {word}")));
    match selector {
        None => Ok(()),
        Some(selector) => Err(ReviewFailure(format!(
            "gate sandbox refused, council gates run only through a local Podman: {} selects a remote Podman service (refused: CONTAINER_HOST, CONTAINER_CONNECTION, --remote, -r, --url, --connection, -c, podman-remote)",
            deep_diff_forge_core::display_safe(&selector)
        ))),
    }
}
pub(crate) struct Sandbox {
    runtime: Vec<String>,
    image: String,
}
impl Sandbox {
    /// The operator selects the runtime command and gate image; neither comes from a candidate or model.
    #[expect(
        clippy::disallowed_methods,
        reason = "the gate-sandbox configuration door: image and runtime come from the environment"
    )]
    pub(crate) fn from_env() -> Result<Self> {
        let image = std::env::var("DDF_COUNCIL_GATE_IMAGE").map_err(|_| {
            ReviewFailure("gate sandbox unavailable: DDF_COUNCIL_GATE_IMAGE is not set".into())
        })?;
        let runtime = std::env::var("DDF_COUNCIL_PODMAN")
            .unwrap_or_else(|_| "podman".into())
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        require(
            !runtime.is_empty() && !image.is_empty(),
            "gate sandbox unavailable: empty runtime or image",
        )?;
        let set = REMOTE_VARIABLES
            .into_iter()
            .filter(|name| std::env::var_os(name).is_some())
            .collect::<Vec<_>>();
        refuse_remote_selectors(&runtime, &set)?;
        Self::with_runtime(runtime, image)
    }
    /// Resolve the runtime's program to an absolute path once (KI-023): the gate command line
    /// starts it by that path, so neither it nor a control command looks in a relative `PATH`
    /// entry or the working directory.
    pub(crate) fn with_runtime(mut runtime: Vec<String>, image: String) -> Result<Self> {
        let program = crate::program(&runtime[0])
            .and_then(|path| path.to_str().map(str::to_owned))
            .ok_or_else(|| {
                ReviewFailure(format!(
                    "gate sandbox unavailable: the runtime {} is neither an absolute path to an executable nor found in an absolute PATH entry (a relative PATH entry is never searched)",
                    deep_diff_forge_core::display_safe(&runtime[0])
                ))
            })?;
        runtime[0] = program;
        Ok(Self { runtime, image })
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "the gate-sandbox door: spawns the container runtime"
    )]
    pub(crate) fn command(&self) -> Result<Command> {
        crate::child_programs_admitted()?;
        // Lane GDOOR (Vesper's answer 0, D6): the descriptor reading, before the runtime's command
        // is made.
        crate::descriptors::refuse_inheritable()?;
        let mut command = Command::new(&self.runtime[0]);
        command
            .args(&self.runtime[1..])
            .env_remove(deep_diff_forge_core::descriptors::RESTARTED_BY);
        Ok(command)
    }
    /// Run one runtime control command under [`CONTROL_DEADLINE`]; `None` means it did not finish.
    #[expect(
        clippy::disallowed_methods,
        reason = "the gate-sandbox door: polls and times the container"
    )]
    fn control(&self, args: &[&str]) -> Result<Option<(ExitStatus, Vec<u8>)>> {
        let mut child = self
            .command()?
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ReviewFailure("missing runtime output stream".into()))?;
        // A detached reader, so a descendant that keeps the pipe open cannot outlast the deadline.
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.take(64 * 1024).read_to_end(&mut bytes);
            let _ = sender.send(bytes);
        });
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                // A descendant may still hold the pipe; the group outlives its reaped leader.
                if let Ok(group) = i32::try_from(child.id()) {
                    let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
                }
                let remaining = CONTROL_DEADLINE.saturating_sub(start.elapsed());
                return Ok(receiver
                    .recv_timeout(remaining)
                    .ok()
                    .map(|bytes| (status, bytes)));
            }
            if start.elapsed() > CONTROL_DEADLINE {
                if let Ok(group) = i32::try_from(child.id()) {
                    let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// Resolve the image to its local ID and its declared environment, in one call so both belong
    /// to the same image. Jobs launch that ID, never the mutable tag, so a re-pointed tag cannot
    /// change what runs after admission, and each receipt names the exact environment. The image's
    /// environment is passed explicitly (every inherited source is switched off, see [`Sandbox::argv`]).
    pub(crate) fn image(&self) -> Result<Image> {
        let output = self.control(&[
            "image",
            "inspect",
            "--format",
            "{{.Id}} {{json .Config.Env}}",
            &self.image,
        ])?;
        let text = output
            .filter(|(status, _)| status.success())
            .map(|(_, stdout)| String::from_utf8_lossy(&stdout).trim().to_owned())
            .unwrap_or_default();
        let (id, env) = text.split_once(' ').unwrap_or((&text, ""));
        let id = id.strip_prefix("sha256:").unwrap_or(id);
        require(
            id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "gate sandbox unavailable: image is not present locally (never pulled implicitly) or did not resolve to an image ID in time",
        )?;
        let env = serde_json::from_str::<Option<Vec<String>>>(env).map_err(|_| {
            ReviewFailure(
                "gate sandbox unavailable: the image's declared environment (`Config.Env` of `podman image inspect`) could not be read".into(),
            )
        })?;
        let env = env
            .unwrap_or_default()
            .into_iter()
            .map(|entry| match entry.split_once('=') {
                Some((key, value)) if variable_name(key) => Ok((key.to_owned(), value.to_owned())),
                // `--env=NAME` without a value, or a pattern, would copy the host's variable.
                _ => Err(ReviewFailure(format!(
                    "gate sandbox refused: the image declares an environment entry that is not NAME=value: {}",
                    deep_diff_forge_core::display_safe(&entry)
                ))),
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Image {
            id: id.to_owned(),
            env,
        })
    }
    /// Measure, before any job slot, that gates will run under rootless Podman as the operator
    /// (KI-021; lane CN round 2, row 3): the controller's effective uid is not 0, Podman itself
    /// reports rootless and maps container id 0 to the controller's uid and gid, and a probe
    /// container started with the gates' isolation flags finds its own uid and gid mapped, through
    /// its `uid_map` and `gid_map` and then Podman's mappings, to the controller's. Any other
    /// answer, a missing or unparseable one, or none in time refuses; the judged values go into
    /// every job's record.
    pub(crate) fn rootless(&self, run_id: &str, image: &Image) -> Result<serde_json::Value> {
        // Off Linux, refused before Podman is asked anything here and before a probe container is
        // started (KI-342). On Linux the argument is the constant `true` and the refusal is never
        // taken.
        judge_platform(cfg!(target_os = "linux"))?;
        let (uid, gid) = (
            nix::unistd::geteuid().as_raw(),
            nix::unistd::getegid().as_raw(),
        );
        // Refused before Podman is asked anything.
        judge_controller(uid)?;
        let info = self
            .control(&[
                "info",
                "--format",
                "{{.Host.Security.Rootless}} {{json .Host.IDMappings}}",
            ])?
            .filter(|(status, _)| status.success())
            .map(|(_, out)| String::from_utf8_lossy(&out).into_owned());
        let name = container_name(run_id, "rootless-probe")?;
        let args = probe_args(&name, image);
        let probe = match &info {
            // Only a rootless Podman is asked to start the probe, and the probe is proved gone.
            Some(answer) if answer.split_whitespace().next() == Some("true") => {
                let out = self.control(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
                self.remove(&name).map_err(|error| {
                    ReviewFailure(format!(
                        "gate sandbox unavailable: the rootless probe container {name}: {error}"
                    ))
                })?;
                match out {
                    Some((status, _)) if !status.success() => {
                        return Err(ReviewFailure(format!(
                            "gate sandbox unavailable: the rootless probe container exited with {}",
                            status.code().map_or_else(
                                || "a signal".to_owned(),
                                |code| format!("status {code}")
                            )
                        )));
                    }
                    out => out.map(|(_, out)| String::from_utf8_lossy(&out).into_owned()),
                }
            }
            _ => None,
        };
        let mut record = judge_rootless(uid, gid, info.as_deref(), probe.as_deref())?;
        // The probe carries what a gate container carries but the controller's own volumes, so a
        // mount the operator's configuration adds shows in it (KI-307).
        let own = std::fs::read_to_string("/proc/self/mountinfo")
            .map_err(|_| unreadable("the controller's own mount table (/proc/self/mountinfo)"))?;
        record["probe_mounts"] =
            judge_mounts(probe.as_deref().unwrap_or_default(), &devices(&own))?;
        record["init"] = init_record(probe.as_deref().unwrap_or_default(), &own);
        Ok(record)
    }
    /// Remove a container that may outlive its killed client, then prove it is gone: `container exists`
    /// must answer 1 (no such container). Any other answer, or no answer in time, is a refusal.
    pub(crate) fn remove(&self, name: &str) -> Result<()> {
        // `--rm` has usually removed it already; this step's own status is not evidence either way.
        let _ = self.control(&["rm", "--force", "--time", "0", name])?;
        let exists = self.control(&["container", "exists", name])?;
        require(
            exists.is_some_and(|(status, _)| status.code() == Some(1)),
            NOT_REMOVED,
        )
    }
    /// Wrap a fixed gate argv. `network` is only true for the controller's dependency vendoring step.
    /// A host path to mount must be UTF-8 without `:` or `,`: `--volume` splits its value at `:`
    /// and its options at `,`, so such a path would mount another directory or add options.
    pub(crate) fn argv(&self, spec: &Spec<'_>) -> Result<Vec<String>> {
        let mounts = [Some(spec.work), Some(spec.source), spec.cargo_home];
        for path in mounts
            .into_iter()
            .flatten()
            .chain(spec.vendor.map(|(p, _)| p))
        {
            require(
                path.to_str().is_some_and(|p| !p.contains([':', ','])),
                "gate sandbox refused: a host path to mount is not UTF-8 or holds ':' or ','",
            )?;
        }
        let mut argv = self.runtime.clone();
        argv.extend(container_args(spec.name, spec.network));
        // conmon's own deadline backs up the controller's; the controller still removes by name.
        argv.push(format!(
            "--timeout={}",
            spec.timeout_seconds.saturating_add(60)
        ));
        argv.push(format!("--volume={}:{WORK}:Z", spec.work.display()));
        argv.push(format!("--volume={}:{SOURCE}:ro,Z", spec.source.display()));
        if let Some(home) = spec.cargo_home {
            argv.push(format!("--volume={}:{CARGO_HOME}:ro,Z", home.display()));
        }
        if let Some((vendor, _)) = spec.vendor {
            argv.push(format!("--volume={}:{VENDOR}:ro,z", vendor.display()));
        }
        if spec.fuzz {
            // The controller pre-creates the mountpoint in its source copy; `U` makes it the job's.
            argv.push(format!(
                "--tmpfs={SOURCE}/{FUZZ_ARTIFACTS}:rw,nosuid,nodev,noexec,size=64m,U"
            ));
        }
        for (key, value) in env(spec) {
            argv.push(format!("--env={key}={value}"));
        }
        argv.push(format!("--workdir={SOURCE}"));
        argv.push(spec.image.id.clone());
        argv.extend(spec.inner.iter().cloned());
        Ok(argv)
    }
    pub(crate) fn record(&self, spec: &Spec<'_>) -> serde_json::Value {
        let mut read_only = vec![SOURCE];
        read_only.extend(spec.cargo_home.map(|_| CARGO_HOME));
        read_only.extend(spec.vendor.map(|_| VENDOR));
        serde_json::json!({
            // Measured before the run, see `rootless` below; a setup that is not refuses.
            "sandbox": "podman-rootless",
            "rootless": spec.rootless,
            "image": self.image,
            "image_id": spec.image.id,
            "image_environment": spec.image.env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(),
            // The container's environment is exactly `environment`: Podman's proxy, host and
            // default sources are switched off (`--http-proxy=false --env-host=false --unsetenv-all`).
            "inherited_environment": "none",
            "container_name": spec.name,
            "network": if spec.network { "default" } else { "none" },
            "root_filesystem": "read-only",
            "capabilities": "all dropped",
            "no_new_privileges": true,
            "userns": "keep-id",
            "user": operator(),
            "host_home_mounted": false,
            "writable_mounts": [WORK],
            "read_only_mounts": read_only,
            "tmpfs_mounts": if spec.fuzz { vec![format!("{SOURCE}/{FUZZ_ARTIFACTS}")] } else { Vec::new() },
            "vendor_sha256": spec.vendor.map(|(_, digest)| digest),
            "memory": "32g",
            "memory_swap": "32g",
            "cpus": cpus(),
            "environment": env(spec).iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(),
            "cargo_target_dir": cargo_target_dir(spec),
            "normal_target_inherited": false,
        })
    }
}

/// The gate image as resolved once per gate command: its local ID and the environment it declares.
pub(crate) struct Image {
    pub(crate) id: String,
    pub(crate) env: Vec<(String, String)>,
}
/// Flags every container of the council carries, gates and the rootless probe alike. The last three
/// switch off each source of environment Podman adds on its own (measured on Podman 6.2.1): the
/// host's proxy variables (`--http-proxy`, on by default), the whole host environment
/// (`env_host` in an operator's `containers.conf`), and Podman's, the image's and
/// `containers.conf`'s defaults (`--unsetenv-all`); the controller then passes every variable,
/// the image's own included, with `--env`, so the record lists the container's environment
/// exactly (KI-020).
const ISOLATION: [&str; 8] = [
    "--read-only",
    "--cap-drop=all",
    "--security-opt=no-new-privileges",
    "--userns=keep-id",
    // Measured: `passthrough` drops both streams when they are redirected to files;
    // `none` still delivers them over the attach and keeps no second copy in logs.
    "--log-driver=none",
    "--http-proxy=false",
    "--env-host=false",
    "--unsetenv-all",
];
/// The gate container's hostname, also passed as `HOSTNAME`, so no generated value is in its
/// environment.
const HOSTNAME: &str = "ddf-council-gate";
/// The message of a container that was not proved gone; a job with it was not read.
pub(crate) const NOT_REMOVED: &str = "gate container was not provably removed";
/// A variable name the controller passes with `--env=NAME=value`: a letter or `_`, then letters,
/// digits or `_`. Anything else (a pattern, an empty name) is not passed.
pub(crate) fn variable_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
/// The refusal of every gate off Linux (KI-342), short enough for the CLI to show whole.
pub(crate) const PLATFORM_REFUSAL: &str = "gate sandbox refused: the council's gates run on Linux only; on this system the controller cannot measure the machine its containers run on";
/// Refuse a gate off Linux (KI-342). [`Sandbox::rootless`] reads the controller's own
/// `/proc/self/mountinfo` and judges the probe's mounts against it; on macOS the containers run in
/// a virtual machine's kernel, where neither means anything. A path that measures that machine
/// instead would accept what is refused here: its own package (GATE-MAC).
fn judge_platform(linux: bool) -> Result<()> {
    require(linux, PLATFORM_REFUSAL)
}
/// Refuse a controller that runs as root: its gates would run as root (KI-021).
fn judge_controller(uid: u32) -> Result<()> {
    require(
        uid != 0,
        "gate sandbox refused: the controller runs as root (effective uid 0); council gates run only under rootless Podman, as an unprivileged user",
    )
}
/// The Podman arguments of every container of the council, the rootless probe and each gate alike
/// (lane CN closing, row 1): `run` and every flag that can change a container's mount table or its
/// identity. A gate adds only its deadline (`--timeout`), the controller's own volumes, its
/// environment, working directory and command; the probe its environment and command. So a mount
/// the operator's configuration or a flag adds to a gate is in the probe's mount table too (the
/// init program `--init` mounts included). The one difference: the dependency-vendoring job has
/// the network (`network`), which adds Podman's own `/etc/resolv.conf`.
fn container_args(name: &str, network: bool) -> Vec<String> {
    let mut argv = ["run", "--rm", "--pull=never"].map(str::to_owned).to_vec();
    argv.extend(ISOLATION.map(str::to_owned));
    argv.extend(
        [
            "--init",
            // An image's declared `VOLUME`s are not mounted (Podman's default makes an anonymous
            // volume for each).
            "--image-volume=ignore",
            "--pids-limit=8192",
            "--memory=32g",
            // Equal to --memory, so the container gets no swap on top of its memory bound.
            "--memory-swap=32g",
        ]
        .map(str::to_owned),
    );
    argv.push(format!("--hostname={HOSTNAME}"));
    argv.push(format!("--cpus={}", cpus()));
    // keep-id maps the operator's uid into the container, but the image's own USER would still
    // run the job; when the two differ (uid 1001 on a GitHub runner) the job cannot read the
    // controller's private source copy (measured: "could not find `Cargo.toml` in `/src`").
    argv.push(format!("--user={}", operator()));
    argv.push(format!("--name={name}"));
    if !network {
        argv.push("--network=none".into());
    }
    argv
}
/// The rootless probe's arguments: [`container_args`], the image's environment, the image and
/// [`PROBE_COMMAND`].
fn probe_args(name: &str, image: &Image) -> Vec<String> {
    let mut args = container_args(name, false);
    args.extend(image.env.iter().map(|(k, v)| format!("--env={k}={v}")));
    args.push(image.id.clone());
    args.extend(PROBE_COMMAND.map(str::to_owned));
    args
}
/// The probe container's command: each file it reads under a `==> FILE <==` header, so the maps
/// cannot be told apart wrongly.
const PROBE_COMMAND: [&str; 8] = [
    "head",
    "-v",
    "-n",
    "100000",
    "/proc/self/status",
    "/proc/self/uid_map",
    "/proc/self/gid_map",
    "/proc/self/mountinfo",
];
/// The source root a known mount may have.
#[derive(Clone, Copy)]
enum Root {
    /// Exactly this.
    Is(&'static str),
    /// A file of the container's own `userdata` directory in Podman's storage.
    EndsWith(&'static str),
    /// Any: the init program, whatever path the runtime's configuration names (recorded).
    Any,
}
/// Any filesystem type: the container's own files bound from Podman's storage, whose type is the
/// host's.
const ANY_TYPE: &str = "";
/// Every mount Podman itself makes in a container started with the council's flags and no
/// `--volume` (KI-307), by mount point, filesystem type and source root, as measured on Podman
/// 6.2.1 (rootless, crun, cgroups v2, overlay storage; Fedora 45) and accepted on Podman 5.7.0
/// (CI's Ubuntu 26.04 runner, council job run 46975974489): the root and the special
/// filesystems, the read-only container's tmpfs directories, the container's own files, and the
/// masks over `/proc` and `/sys`. Judged by point and type, not by a path prefix, so a `devices`
/// entry under `/dev` (measured: `/dev/fuse` as `devtmpfs`) or a bind under `/proc` is refused.
const PODMAN_MOUNTS: [(&str, &str, Root); 40] = [
    ("/", "overlay", Root::Is("/")),
    ("/proc", "proc", Root::Is("/")),
    ("/dev", "tmpfs", Root::Is("/")),
    ("/sys", "sysfs", Root::Is("/")),
    ("/dev/pts", "devpts", Root::Is("/")),
    ("/dev/mqueue", "mqueue", Root::Is("/")),
    ("/sys/fs/cgroup", "cgroup2", Root::Is("/")),
    ("/dev/shm", "tmpfs", Root::Is("/")),
    ("/run", "tmpfs", Root::Is("/")),
    ("/tmp", "tmpfs", Root::Is("/")),
    ("/var/tmp", "tmpfs", Root::Is("/")),
    (
        "/etc/hostname",
        "tmpfs",
        Root::EndsWith("/userdata/hostname"),
    ),
    ("/etc/hosts", "tmpfs", Root::EndsWith("/userdata/hosts")),
    (
        "/run/.containerenv",
        "tmpfs",
        Root::EndsWith("/userdata/.containerenv"),
    ),
    (
        "/run/secrets",
        "tmpfs",
        Root::EndsWith("/userdata/run/secrets"),
    ),
    ("/etc/passwd", ANY_TYPE, Root::EndsWith("/userdata/passwd")),
    ("/etc/group", ANY_TYPE, Root::EndsWith("/userdata/group")),
    ("/dev/null", "devtmpfs", Root::Is("/null")),
    ("/dev/zero", "devtmpfs", Root::Is("/zero")),
    ("/dev/full", "devtmpfs", Root::Is("/full")),
    ("/dev/tty", "devtmpfs", Root::Is("/tty")),
    ("/dev/random", "devtmpfs", Root::Is("/random")),
    ("/dev/urandom", "devtmpfs", Root::Is("/urandom")),
    ("/proc/acpi", "tmpfs", Root::Is("/")),
    ("/proc/scsi", "tmpfs", Root::Is("/")),
    ("/proc/kcore", "devtmpfs", Root::Is("/null")),
    ("/proc/keys", "devtmpfs", Root::Is("/null")),
    ("/proc/latency_stats", "devtmpfs", Root::Is("/null")),
    ("/proc/timer_list", "devtmpfs", Root::Is("/null")),
    ("/proc/interrupts", "devtmpfs", Root::Is("/null")),
    ("/sys/devices/virtual/powercap", "tmpfs", Root::Is("/")),
    ("/sys/firmware", "tmpfs", Root::Is("/")),
    ("/sys/fs/selinux", "tmpfs", Root::Is("/")),
    ("/proc/asound", "proc", Root::Is("/asound")),
    ("/proc/bus", "proc", Root::Is("/bus")),
    ("/proc/fs", "proc", Root::Is("/fs")),
    ("/proc/irq", "proc", Root::Is("/irq")),
    ("/proc/sys", "proc", Root::Is("/sys")),
    ("/proc/sysrq-trigger", "proc", Root::Is("/sysrq-trigger")),
    // `--init`: the init program the runtime's configuration names (`init_path`; catatonit by
    // default), from the host's filesystem whatever its type; recorded, not verified.
    ("/run/podman-init", ANY_TYPE, Root::Any),
];
/// Judge the probe's `/proc/self/mountinfo` (KI-307): every mount point is one Podman itself makes
/// ([`PODMAN_MOUNTS`]: point, type and source root), each at most once. Returns the judged list
/// (`<point> <type>`), or a refusal naming the other mount points (escaped).
/// The init program's mount in the probe (`--init`, at `/run/podman-init`), with its identity as
/// the controller sees it: the path of that device and source root in the controller's own mount
/// table, and the file's device, inode, size, mode and owner there (lane CN closing, row 1). The
/// runtime's configuration names the program (`init_path`), so it is recorded, not verified.
fn init_record(probe: &str, own: &str) -> serde_json::Value {
    use std::os::unix::fs::MetadataExt as _;
    let Some(fields) = probe_section(probe, "/proc/self/mountinfo").and_then(|lines| {
        lines
            .into_iter()
            .map(|line| line.split(' ').collect::<Vec<_>>())
            .find(|fields| fields.get(4) == Some(&"/run/podman-init"))
    }) else {
        return serde_json::Value::Null;
    };
    let (device, root) = (fields[2], fields[3]);
    // The controller's own mount of that device whose source root holds the init's.
    let path = own
        .lines()
        .map(|line| line.split(' ').collect::<Vec<_>>())
        .filter(|mount| mount.get(2) == Some(&device))
        .filter_map(|mount| {
            let (base, point) = (*mount.get(3)?, *mount.get(4)?);
            let rest = if base == "/" {
                Some(root)
            } else {
                root.strip_prefix(base).filter(|rest| rest.starts_with('/'))
            }?;
            Some((base.len(), format!("{}{rest}", point.trim_end_matches('/'))))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, path)| path);
    let identity = path
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok())
        .map(|file| {
            serde_json::json!({
                "device": file.dev(),
                "inode": file.ino(),
                "size": file.len(),
                "mode": format!("{:o}", file.mode()),
                "owner": file.uid(),
            })
        });
    serde_json::json!({
        "point": "/run/podman-init",
        "device": device,
        "source_root": root,
        "controller_path": path,
        "controller_identity": identity,
    })
}
/// The devices (`major:minor`) of a mount table: a probe mount on one of the controller's is backed
/// by the host.
fn devices(mountinfo: &str) -> Vec<String> {
    mountinfo
        .lines()
        .filter_map(|line| line.split(' ').nth(2))
        .map(str::to_owned)
        .collect()
}
/// The mounts Podman itself backs from the host, the only host-backed mounts a probe may hold
/// (lane CN closing, row 2), each with why it is on a host device; measured on Podman 6.2.1
/// (Fedora 45: storage on btrfs, the run root on the user's tmpfs). Their point, type and
/// source root are judged by [`PODMAN_MOUNTS`] first.
const PODMAN_HOST_BACKED: [(&str, &str); 19] = [
    (
        "/etc/passwd",
        "the container's own file in Podman's storage",
    ),
    ("/etc/group", "the container's own file in Podman's storage"),
    (
        "/etc/hostname",
        "the container's own file in Podman's run root",
    ),
    (
        "/etc/hosts",
        "the container's own file in Podman's run root",
    ),
    (
        "/run/.containerenv",
        "the container's own file in Podman's run root",
    ),
    (
        "/run/secrets",
        "the container's own directory in Podman's run root",
    ),
    (
        "/dev/null",
        "a device node bound from the host's devtmpfs (rootless cannot make one)",
    ),
    ("/dev/zero", "a device node bound from the host's devtmpfs"),
    ("/dev/full", "a device node bound from the host's devtmpfs"),
    ("/dev/tty", "a device node bound from the host's devtmpfs"),
    (
        "/dev/random",
        "a device node bound from the host's devtmpfs",
    ),
    (
        "/dev/urandom",
        "a device node bound from the host's devtmpfs",
    ),
    ("/proc/kcore", "masked by the host's /dev/null"),
    ("/proc/keys", "masked by the host's /dev/null"),
    ("/proc/latency_stats", "masked by the host's /dev/null"),
    ("/proc/timer_list", "masked by the host's /dev/null"),
    ("/proc/interrupts", "masked by the host's /dev/null"),
    (
        "/sys/fs/cgroup",
        "cgroup2 has one superblock for the whole system",
    ),
    (
        "/run/podman-init",
        "the init program the runtime's configuration names, from the host",
    ),
];
/// The source a known mount must name where Podman's own differs from what a host bind shows
/// (lane CN closing, row 2): Podman's own `/dev/shm` is `shm`, a host tmpfs `tmpfs`.
const PODMAN_SOURCES: [(&str, &str); 1] = [("/dev/shm", "shm")];
fn judge_mounts(probe: &str, host: &[String]) -> Result<serde_json::Value> {
    let lines = probe_section(probe, "/proc/self/mountinfo")
        .filter(|lines| !lines.is_empty())
        .ok_or_else(|| unreadable("the probe container's mountinfo"))?;
    let mut judged = Vec::new();
    let mut other = Vec::new();
    for line in lines {
        let fields = line.split(' ').collect::<Vec<_>>();
        let separator = fields.iter().position(|field| *field == "-");
        let (Some(device), Some(root), Some(point), Some(kind), Some(source)) = (
            fields.get(2),
            fields.get(3),
            fields.get(4),
            separator.and_then(|at| fields.get(at + 1)),
            separator.and_then(|at| fields.get(at + 2)),
        ) else {
            other.push(line.to_owned());
            continue;
        };
        // Rule 1: a mount Podman itself makes, by point, type and source root (and source).
        let known = PODMAN_MOUNTS.iter().any(|(known, known_kind, known_root)| {
            known == point
                && (known_kind.is_empty() || known_kind == kind)
                && match known_root {
                    Root::Is(exact) => root == exact,
                    Root::EndsWith(end) => root.ends_with(end),
                    Root::Any => true,
                }
        }) && PODMAN_SOURCES
            .iter()
            .all(|(at, named)| at != point || named == source);
        // Rule 2: on a device of the controller's own mount table, only what Podman itself
        // backs from the host.
        let host_backed = host.iter().any(|own| own == device);
        let backed_by_podman = PODMAN_HOST_BACKED.iter().any(|(at, _)| at == point);
        let entry = format!("{point} {kind}");
        if host_backed && !backed_by_podman {
            other.push(format!("{point} ({kind}, on host device {device})"));
        } else if known && !judged.contains(&entry) {
            judged.push(entry);
        } else {
            other.push(format!("{point} ({kind})"));
        }
    }
    if !other.is_empty() {
        // The refusal's first line is short and fixed, within what the CLI shows of a refusal; the
        // mount points follow it one per line (lane CN closing, row 4), which the CLI prints whole.
        let mut lines = other
            .iter()
            .take(SHOWN_MOUNTS)
            .map(|mount| deep_diff_forge_core::display_safe(mount).into_owned())
            .collect::<Vec<_>>();
        if other.len() > SHOWN_MOUNTS {
            lines.push(format!("and {} more", other.len() - SHOWN_MOUNTS));
        }
        return Err(ReviewFailure(format!(
            "{MOUNT_REFUSAL}\n{}",
            lines.join("\n")
        )));
    }
    Ok(serde_json::json!(judged))
}
/// The mount refusal's first line (lane CN closing, row 4): what is refused and where to look, short
/// enough for the CLI to show whole; the set Podman makes is named with its release in the documents.
pub(crate) const MOUNT_REFUSAL: &str = "gate sandbox refused: mounts neither the controller nor Podman makes (the lines above); look in CONTAINERS_CONF*, containers.conf, mounts.conf, or report one of Podman's own";
/// How many mount points a refusal names, the rest counted ("and N more").
const SHOWN_MOUNTS: usize = 10;
/// The lines of one file in the probe's output, by its `==> FILE <==` header; `None` without one.
fn probe_section<'a>(probe: &'a str, file: &str) -> Option<Vec<&'a str>> {
    let header = format!("==> {file} <==");
    let mut lines = probe.lines().skip_while(|line| line.trim() != header);
    lines.next()?;
    Some(
        lines
            .take_while(|line| !line.starts_with("==> "))
            .filter(|line| !line.trim().is_empty())
            .collect(),
    )
}
/// An id map: `(inside, outside, count)` ranges, from Podman's JSON or a `/proc/*/uid_map` file.
type IdMap = Vec<(u64, u64, u64)>;
/// Where `id` lands through `map`, if a range holds it.
fn map_id(map: &IdMap, id: u64) -> Option<u64> {
    map.iter()
        .find(|(inside, _, count)| id >= *inside && id - inside < *count)
        .map(|(inside, outside, _)| outside + (id - inside))
}
/// Podman's `uidmap` or `gidmap` (`[{container_id, host_id, size}, …]`), or `None` when it is not
/// that shape or empty.
fn podman_map(mappings: &serde_json::Value, key: &str) -> Option<IdMap> {
    let ranges = mappings.get(key)?.as_array()?;
    let map = ranges
        .iter()
        .map(|range| {
            let field = |name| range.get(name)?.as_u64();
            Some((field("container_id")?, field("host_id")?, field("size")?))
        })
        .collect::<Option<IdMap>>()?;
    (!map.is_empty()).then_some(map)
}
/// A `/proc/*/uid_map` or `gid_map` file's ranges, or `None` when a line is not three numbers or
/// there is none.
fn proc_map(lines: &[&str]) -> Option<IdMap> {
    let map = lines
        .iter()
        .map(|line| {
            let fields = line
                .split_whitespace()
                .map(str::parse::<u64>)
                .collect::<std::result::Result<Vec<_>, _>>()
                .ok()?;
            let [inside, outside, count] = fields[..] else {
                return None;
            };
            Some((inside, outside, count))
        })
        .collect::<Option<IdMap>>()?;
    (!map.is_empty()).then_some(map)
}
/// The rootless verdict from what was measured: `info` is Podman's answer
/// (`<rootless> <id mappings JSON>`), `probe` the probe container's output of [`PROBE_COMMAND`].
/// Returns the record of the judged values, or a refusal whose words name the measurement that
/// failed.
pub(crate) fn judge_rootless(
    uid: u32,
    gid: u32,
    info: Option<&str>,
    probe: Option<&str>,
) -> Result<serde_json::Value> {
    judge_controller(uid)?;
    let info = info.ok_or_else(|| {
        ReviewFailure(
            "gate sandbox unavailable: Podman did not say in time whether it runs rootless (`podman info`)".into(),
        )
    })?;
    let (rootless, mappings) = info.trim().split_once(' ').unwrap_or((info.trim(), "null"));
    match rootless {
        "true" => {}
        "false" => {
            return Err(ReviewFailure(
                "gate sandbox refused: Podman reports rootless=false (a rootful Podman, or a client of a rootful service); council gates run only under rootless Podman".into(),
            ));
        }
        _ => {
            return Err(ReviewFailure(
                "gate sandbox unavailable: Podman's answer to whether it runs rootless was not true or false".into(),
            ));
        }
    }
    let (mappings, podman_users, podman_groups) = judge_podman_maps(uid, gid, mappings)?;
    let probe = probe.ok_or_else(|| {
        ReviewFailure(
            "gate sandbox unavailable: the rootless probe container did not run in time".into(),
        )
    })?;
    let effective = |field: &str| {
        probe_section(probe, "/proc/self/status")?
            .into_iter()
            .find_map(|line| line.strip_prefix(field))
            .and_then(|ids| ids.split_whitespace().nth(1)?.parse::<u32>().ok())
    };
    let (Some(inside_user), Some(inside_group)) = (effective("Uid:"), effective("Gid:")) else {
        return Err(ReviewFailure(
            "gate sandbox unavailable: the rootless probe container did not report its uid and gid"
                .into(),
        ));
    };
    require(
        inside_user == uid && inside_group == gid,
        format!(
            "gate sandbox refused: the probe container ran as {inside_user}:{inside_group}, not as the controller's {uid}:{gid}"
        ),
    )?;
    let section = |file| probe_section(probe, file).and_then(|lines| proc_map(&lines));
    let (Some(uid_map), Some(gid_map)) =
        (section("/proc/self/uid_map"), section("/proc/self/gid_map"))
    else {
        return Err(unreadable("the probe container's uid_map or gid_map"));
    };
    // The probe's ids land in Podman's namespace through its own maps, then on the host
    // through Podman's: both must land on the controller's.
    let on_host = |inside: u32, own: &IdMap, podman: &IdMap| {
        map_id(own, u64::from(inside)).and_then(|parent| map_id(podman, parent))
    };
    let (host_user, host_group) = (
        on_host(inside_user, &uid_map, &podman_users),
        on_host(inside_group, &gid_map, &podman_groups),
    );
    require(
        host_user == Some(u64::from(uid)) && host_group == Some(u64::from(gid)),
        format!(
            "gate sandbox refused: the probe container's maps put its {inside_user}:{inside_group} on host ids {}:{}, not on the controller's {uid}:{gid}",
            shown(host_user),
            shown(host_group)
        ),
    )?;
    let ranges = |map: &IdMap| {
        map.iter()
            .map(|(inside, outside, count)| format!("{inside} {outside} {count}"))
            .collect::<Vec<_>>()
    };
    Ok(serde_json::json!({
        "controller_uid": uid,
        "controller_gid": gid,
        "podman_rootless": true,
        "podman_id_mappings": mappings,
        "podman_container_root_on_host": format!("{uid}:{gid}"),
        "container_uid": inside_user,
        "container_gid": inside_group,
        "container_uid_map": ranges(&uid_map),
        "container_gid_map": ranges(&gid_map),
        "container_ids_on_host": format!("{uid}:{gid}"),
    }))
}
/// A refusal for a measurement that could not be read.
fn unreadable(what: &str) -> ReviewFailure {
    ReviewFailure(format!(
        "gate sandbox refused: {what} could not be read, so rootless cannot be judged"
    ))
}
/// Podman's id mappings (`podman info`), judged: they parse, hold a `uidmap` and a `gidmap`, and
/// put container id 0 on the controller's uid and gid. Returns them, parsed, with both maps.
fn judge_podman_maps(
    uid: u32,
    gid: u32,
    mappings: &str,
) -> Result<(serde_json::Value, IdMap, IdMap)> {
    let mappings = serde_json::from_str::<serde_json::Value>(mappings)
        .map_err(|_| unreadable("Podman's id mappings (`podman info`)"))?;
    let (Some(users), Some(groups)) = (
        podman_map(&mappings, "uidmap"),
        podman_map(&mappings, "gidmap"),
    ) else {
        return Err(unreadable("Podman's uidmap or gidmap (`podman info`)"));
    };
    let (root_user, root_group) = (map_id(&users, 0), map_id(&groups, 0));
    require(
        root_user == Some(u64::from(uid)) && root_group == Some(u64::from(gid)),
        format!(
            "gate sandbox refused: Podman's id mappings put container id 0 on host ids {}:{}, not on the controller's {uid}:{gid}",
            shown(root_user),
            shown(root_group)
        ),
    )?;
    Ok((mappings, users, groups))
}
/// An id in a refusal: the number, or `none` where no range held it.
fn shown(id: Option<u64>) -> String {
    id.map_or_else(|| "none".to_owned(), |id| id.to_string())
}

pub(crate) struct Spec<'a> {
    pub(crate) name: &'a str,
    pub(crate) image: &'a Image,
    /// What [`Sandbox::rootless`] measured for this gate command.
    pub(crate) rootless: &'a serde_json::Value,
    /// Writable scratch, mounted at `/work`.
    pub(crate) work: &'a Path,
    /// The job's copy of the sealed snapshot, mounted read-only at `/src`.
    pub(crate) source: &'a Path,
    /// Controller-written Cargo home holding only the vendored-source config, mounted read-only.
    pub(crate) cargo_home: Option<&'a Path>,
    /// The run's sealed vendor directory and its recorded digest.
    pub(crate) vendor: Option<(&'a Path, &'a str)>,
    pub(crate) inner: &'a [String],
    pub(crate) timeout_seconds: u64,
    pub(crate) network: bool,
    /// cargo-mutants copies the tree per mutant; a shared target dir would cross-contaminate (AP-32).
    pub(crate) mutation: bool,
    pub(crate) fuzz: bool,
}
/// The controller's own effective `uid:gid`, which every gate container runs as. Taken from the
/// kernel, which cannot fail: before, it was read from `/proc/self` and fell back to `0:0`, so on a
/// host without `/proc` (macOS, a container without it mounted) every gate ran as root.
fn operator() -> String {
    format!("{}:{}", nix::unistd::geteuid(), nix::unistd::getegid())
}
/// All host CPUs but one, so a gate cannot starve the controller that supervises it.
fn cpus() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .saturating_sub(1)
        .max(1)
}
fn cargo_target_dir(spec: &Spec<'_>) -> Option<String> {
    (!spec.mutation).then(|| format!("{WORK}/target"))
}
/// The container's whole environment: the image's declared variables, then the controller's,
/// which replace an image variable of the same name. Nothing else reaches the container.
fn env(spec: &Spec<'_>) -> Vec<(String, String)> {
    let own = controller_env(spec);
    let mut env = spec
        .image
        .env
        .iter()
        .filter(|(key, _)| !own.iter().any(|(name, _)| name == key))
        .cloned()
        .collect::<Vec<_>>();
    env.extend(own.into_iter().map(|(k, v)| (k.to_owned(), v)));
    env
}
fn controller_env(spec: &Spec<'_>) -> Vec<(&'static str, String)> {
    let cargo_home = match spec.cargo_home {
        Some(_) => CARGO_HOME.to_owned(),
        // Only the vendoring job (which downloads) and the antipatterns gate (no Cargo) use scratch.
        None => format!("{WORK}/cargo-home"),
    };
    let mut env = vec![
        ("HOSTNAME", HOSTNAME.to_owned()),
        ("HOME", format!("{WORK}/home")),
        ("CARGO_HOME", cargo_home),
        ("TMPDIR", format!("{WORK}/tmp")),
        ("RUSTUP_TOOLCHAIN", STABLE_TOOLCHAIN.into()),
    ];
    if !spec.network {
        env.push(("CARGO_NET_OFFLINE", "true".into()));
    }
    if let Some(target) = cargo_target_dir(spec) {
        env.push(("CARGO_TARGET_DIR", target));
    }
    if spec.mutation {
        // The exemption oracle observes emitted MIR; giving the mutation gate the same flag means
        // a build script cannot tell the two jobs apart by it (council r14).
        env.push(("CARGO_ENCODED_RUSTFLAGS", MUTATION_RUSTFLAGS.into()));
    }
    env
}
/// The extra rustc output both mutation-environment jobs emit (see [`env`]).
pub(crate) const MUTATION_RUSTFLAGS: &str = "--emit=link,mir";
/// Cargo configuration that resolves every crate from the run's read-only vendor directory.
pub(crate) const VENDORED_CONFIG: &str = "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n[source.vendored-sources]\ndirectory = \"/vendor\"\n";
/// Container name: run, job and a per-invocation nonce, so a container left by another invocation
/// with the same run ID is never confused with, or removed as, this one.
pub(crate) fn container_name(run_id: &str, job: &str) -> Result<String> {
    let mut nonce = [0_u8; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let nonce = u64::from_ne_bytes(nonce);
    Ok(format!(
        "ddf-council-{}-{job}-{nonce:016x}",
        &run_id[..run_id.len().min(16)]
    ))
}

#[cfg(test)]
mod tests {
    use super::{Image, Sandbox, Spec};
    use std::path::Path;

    /// An image as `image inspect` describes the council's own (its declared variables, and one the
    /// controller replaces).
    fn image() -> &'static Image {
        static IMAGE: std::sync::OnceLock<Image> = std::sync::OnceLock::new();
        IMAGE.get_or_init(|| Image {
            id: "i".into(),
            env: [
                ("container", "oci"),
                ("RUSTUP_HOME", "/opt/rustup"),
                ("PATH", "/opt/cargo/bin:/usr/bin"),
                ("LANG", "C.UTF-8"),
                // The controller's value replaces an image variable of the same name.
                ("HOME", "/image-home"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .to_vec(),
        })
    }
    static NULL: serde_json::Value = serde_json::Value::Null;

    /// G-CI-1f: `:` and `,` in a mounted host path are refused before the path reaches
    /// `--volume`.
    #[test]
    fn a_colon_in_a_mounted_path_is_refused() {
        let spec = |work: &'static str| Spec {
            name: "n",
            image: image(),
            rootless: &NULL,
            work: Path::new(work),
            source: Path::new("/run/src"),
            cargo_home: None,
            vendor: None,
            inner: &[],
            timeout_seconds: 1,
            network: false,
            mutation: false,
            fuzz: false,
        };
        let sandbox = printing(0);
        for bad in ["/run/a:b", "/run/a,b", "/run/a:/etc:rw"] {
            assert!(sandbox.argv(&spec(bad)).is_err(), "{bad} reaches --volume");
        }
        let argv = sandbox.argv(&spec("/run/work")).unwrap();
        assert!(
            argv.contains(&"--volume=/run/work:/work:Z".to_owned()),
            "{argv:?}"
        );
    }

    /// SECURITY.md (council sandbox): "A host path to mount that is not UTF-8 or holds `:` or `,`
    /// is refused before the sandbox starts." The other half of the test above: a path that is
    /// not UTF-8, in each of the four mount slots, is refused with the guard's own message, and
    /// none reaches `--volume` in a lossy form. Unix only (a path from raw bytes); elsewhere a
    /// path is UTF-16 and the case cannot be built this way.
    #[cfg(unix)]
    #[test]
    fn a_mounted_path_that_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStrExt as _;
        let bad = Path::new(std::ffi::OsStr::from_bytes(b"/run/not-utf8-\xff\xfe"));
        let good = Path::new("/run/ok");
        assert!(bad.to_str().is_none(), "the case must not be UTF-8");
        let spec = |slot: usize| Spec {
            name: "n",
            image: image(),
            rootless: &NULL,
            work: if slot == 0 { bad } else { good },
            source: if slot == 1 { bad } else { good },
            cargo_home: Some(if slot == 2 { bad } else { good }),
            vendor: Some((if slot == 3 { bad } else { good }, "digest")),
            inner: &[],
            timeout_seconds: 1,
            network: false,
            mutation: false,
            fuzz: false,
        };
        let sandbox = printing(0);
        for slot in 0..4 {
            let refused = sandbox.argv(&spec(slot)).map_or_else(
                |error| error.to_string(),
                |argv| format!("not refused: {argv:?}"),
            );
            assert!(
                refused.contains("a host path to mount is not UTF-8"),
                "a path that is not UTF-8 in mount slot {slot}: {refused}"
            );
        }
        // The control: the same spec with every slot UTF-8 is built.
        let argv = sandbox.argv(&spec(4)).unwrap();
        assert!(
            argv.contains(&"--volume=/run/ok:/work:Z".to_owned()),
            "{argv:?}"
        );
    }

    /// A runtime whose control command is a shell script printing `bytes` zero bytes to stdout.
    fn printing(bytes: usize) -> Sandbox {
        Sandbox {
            runtime: vec![
                "/bin/sh".into(),
                "-c".into(),
                format!("head -c {bytes} /dev/zero"),
                "fake-runtime".into(),
            ],
            image: "unused".into(),
        }
    }

    /// The controller keeps a runtime control command's stdout up to 64 KiB and no more: a
    /// runtime (or a descendant holding its pipe) cannot grow the controller's memory without
    /// bound, and output inside the bound reaches the caller whole.
    #[test]
    fn control_output_is_kept_whole_up_to_64_kib_and_no_further() {
        crate::clean_rerun!(control_output_is_kept_whole_up_to_64_kib_and_no_further);
        if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            // Off Linux the runtime door refuses before a program starts (KI-454, lane MACX).
            assert!(
                matches!(printing(0).control(&[]), Err(crate::ReviewFailure(words)) if words == crate::CHILD_PROGRAMS_REFUSAL),
                "a control command off Linux"
            );
            return;
        }
        let (status, bytes) = printing(60_000).control(&[]).unwrap().unwrap();
        assert!(status.success(), "{status:?}");
        assert_eq!(bytes.len(), 60_000);
        let (_, bytes) = printing(200_000).control(&[]).unwrap().unwrap();
        assert_eq!(bytes.len(), 64 * 1024);
    }

    /// KI-020: the container's environment is exactly what `environment.json` lists. Every source
    /// Podman adds on its own is switched off by flag (measured on Podman 6.2.1: the host's proxy
    /// variables with credentials by default, the whole host environment under `env_host`, image
    /// and `containers.conf` defaults), and every variable, the image's own included, is passed
    /// with `--env`; the `--env` values and the record's list are one list.
    #[test]
    fn the_container_environment_is_exactly_the_record() {
        for (mutation, cargo_home) in [(false, None), (true, Some(Path::new("/run/home")))] {
            let spec = Spec {
                name: "n",
                image: image(),
                rootless: &NULL,
                work: Path::new("/run/work"),
                source: Path::new("/run/src"),
                cargo_home,
                vendor: None,
                inner: &[],
                timeout_seconds: 1,
                network: false,
                mutation,
                fuzz: false,
            };
            let sandbox = printing(0);
            let argv = sandbox.argv(&spec).unwrap();
            for flag in [
                "--http-proxy=false",
                "--env-host=false",
                "--unsetenv-all",
                "--hostname=ddf-council-gate",
            ] {
                assert!(argv.iter().any(|a| a == flag), "{flag} missing: {argv:?}");
            }
            let passed = argv
                .iter()
                .filter_map(|a| a.strip_prefix("--env="))
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let record = sandbox.record(&spec);
            let listed = record["environment"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            assert_eq!(passed, listed);
            assert_eq!(record["inherited_environment"], "none");
            for expected in [
                "container=oci",
                "PATH=/opt/cargo/bin:/usr/bin",
                "HOSTNAME=ddf-council-gate",
                "HOME=/work/home",
                "RUSTUP_TOOLCHAIN=1.99.1",
            ] {
                assert!(
                    listed.iter().any(|v| v == expected),
                    "{expected}: {listed:?}"
                );
            }
            assert!(
                !listed.iter().any(|v| v == "HOME=/image-home"),
                "{listed:?}"
            );
            let names = listed
                .iter()
                .map(|v| v.split_once('=').unwrap().0)
                .collect::<Vec<_>>();
            let unique = names.iter().collect::<std::collections::BTreeSet<_>>();
            assert_eq!(unique.len(), names.len(), "a name passed twice: {names:?}");
        }
    }

    /// KI-342: off Linux every gate is refused by one fixed sentence the CLI shows whole ("error: "
    /// and it within 200 bytes); on Linux the platform judgment passes and the measurement goes on.
    #[test]
    fn gates_are_refused_off_linux_by_one_sentence() {
        use super::{PLATFORM_REFUSAL, judge_platform};
        assert!(judge_platform(true).is_ok());
        let refused = judge_platform(false).unwrap_err().0;
        assert_eq!(refused, PLATFORM_REFUSAL);
        assert_eq!(
            refused,
            "gate sandbox refused: the council's gates run on Linux only; on this system the controller cannot measure the machine its containers run on"
        );
        assert!(PLATFORM_REFUSAL.len() + "error: ".len() <= 200);
        assert!(!PLATFORM_REFUSAL.contains('\n'));
        // The judgment the measurement starts with is this build's own platform.
        assert_eq!(
            judge_platform(cfg!(target_os = "linux")).is_ok(),
            cfg!(target_os = "linux")
        );
    }

    /// KI-021: rootless is measured, and each answer that is not "an unprivileged controller, a
    /// rootless Podman and a probe container running as the controller's uid" refuses with words.
    #[test]
    fn rootless_is_measured_or_refused() {
        use super::judge_rootless;
        let info = r#"true {"uidmap":[{"container_id":0,"host_id":1000,"size":1},{"container_id":1,"host_id":524288,"size":65536}],"gidmap":[{"container_id":0,"host_id":1000,"size":1},{"container_id":1,"host_id":524288,"size":65536}]}"#;
        // What Podman 6.2.1 (rootless, --userns=keep-id) showed: the probe's 1000 is id 0 of
        // Podman's namespace, which is the controller's 1000 on the host.
        let probe = "==> /proc/self/status <==\nName:\thead\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n\n==> /proc/self/uid_map <==\n         0          1       1000\n      1000          0          1\n      1001       1001      64536\n\n==> /proc/self/gid_map <==\n         0          1       1000\n      1000          0          1\n      1001       1001      64536\n";
        let record = judge_rootless(1000, 1000, Some(info), Some(probe)).unwrap();
        assert_eq!(record["podman_rootless"], true);
        assert_eq!(record["container_uid"], 1000);
        assert_eq!(record["controller_uid"], 1000);
        assert_eq!(record["container_uid_map"][1], "1000 0 1");
        assert_eq!(record["container_gid_map"][1], "1000 0 1");
        assert_eq!(record["container_ids_on_host"], "1000:1000");
        assert_eq!(record["podman_container_root_on_host"], "1000:1000");
        assert_eq!(record["podman_id_mappings"]["uidmap"][0]["host_id"], 1000);
        let refused = |uid, info: Option<&str>, probe: Option<&str>| {
            judge_rootless(uid, 1000, info, probe)
                .unwrap_err()
                .to_string()
        };
        assert!(refused(0, Some(info), Some(probe)).contains("the controller runs as root"));
        assert!(
            refused(1000, Some("false null"), Some(probe))
                .contains("Podman reports rootless=false")
        );
        assert!(refused(1000, None, Some(probe)).contains("did not say in time"));
        assert!(refused(1000, Some("maybe"), Some(probe)).contains("not true or false"));
        assert!(refused(1000, Some(info), None).contains("probe container did not run"));
        assert!(
            refused(1000, Some(info), Some("==> /proc/self/status <==\nUid:\n"))
                .contains("did not report its uid")
        );
        let as_root = probe.replace("Uid:\t1000\t1000", "Uid:\t0\t0");
        assert!(
            refused(1000, Some(info), Some(&as_root))
                .contains("the probe container ran as 0:1000, not as the controller's 1000:1000")
        );
        // Podman's mappings: null, unparseable, without a gidmap, or container 0 elsewhere.
        for (bad, words) in [
            (
                "true null",
                "Podman's uidmap or gidmap (`podman info`) could not be read",
            ),
            (
                "true {not json",
                "Podman's id mappings (`podman info`) could not be read",
            ),
            (
                r#"true {"uidmap":[{"container_id":0,"host_id":1000,"size":1}]}"#,
                "Podman's uidmap or gidmap",
            ),
            (
                r#"true {"uidmap":[{"container_id":0,"host_id":2000,"size":1}],"gidmap":[{"container_id":0,"host_id":1000,"size":1}]}"#,
                "put container id 0 on host ids 2000:1000, not on the controller's 1000:1000",
            ),
        ] {
            assert!(
                refused(1000, Some(bad), Some(probe)).contains(words),
                "{bad}"
            );
        }
        // The probe's own maps: `0 5000 1` (its 1000 held by no range), a missing gid_map line,
        // a missing file, or a map that leads to another id of Podman's namespace.
        let stand_in = probe.replace(
            "         0          1       1000\n      1000          0          1\n      1001       1001      64536\n\n==> /proc/self/gid_map",
            "         0       5000          1\n\n==> /proc/self/gid_map",
        );
        assert!(
            refused(1000, Some(info), Some(&stand_in))
                .contains("put its 1000:1000 on host ids none:1000")
        );
        let no_gid_lines = &probe[..probe.find("==> /proc/self/gid_map <==").unwrap() + 27];
        assert!(
            refused(1000, Some(info), Some(no_gid_lines))
                .contains("the probe container's uid_map or gid_map could not be read")
        );
        let no_gid_file = probe.replace("==> /proc/self/gid_map <==", "==> /proc/self/other <==");
        assert!(refused(1000, Some(info), Some(&no_gid_file)).contains("could not be read"));
        let elsewhere = probe.replace("      1000          0          1\n      1001       1001      64536\n\n==> /proc/self/gid_map", "      1000          5          1\n      1001       1001      64536\n\n==> /proc/self/gid_map");
        assert!(
            refused(1000, Some(info), Some(&elsewhere))
                .contains("put its 1000:1000 on host ids 524292:1000")
        );
    }

    /// The probe's `/proc/self/mountinfo` as Podman 6.2.1 showed it (KI-307; options cut, the
    /// container id and the account's home shortened).
    const MOUNTINFO: &str = "\
1817 2508 0:92 /containers/overlay-containers/c0ffee/userdata/run/secrets /run/secrets ro - tmpfs tmpfs rw\n\
1870 2507 0:92 /containers/overlay-containers/c0ffee/userdata/hostname /etc/hostname ro - tmpfs tmpfs rw\n\
1905 2507 0:92 /containers/overlay-containers/c0ffee/userdata/hosts /etc/hosts ro - tmpfs tmpfs rw\n\
2076 2511 0:163 / /dev/shm ro - tmpfs shm rw\n\
2077 2507 0:38 /home/user/.local/share/containers/storage/overlay-containers/c0ffee/userdata/passwd /etc/passwd ro - btrfs /dev/mapper/luks-ae7860f1-37a3-4769-a0a4-8863d8280560 rw\n\
2078 2507 0:38 /home/user/.local/share/containers/storage/overlay-containers/c0ffee/userdata/group /etc/group ro - btrfs /dev/mapper/luks-ae7860f1-37a3-4769-a0a4-8863d8280560 rw\n\
2079 2508 0:92 /containers/overlay-containers/c0ffee/userdata/.containerenv /run/.containerenv ro - tmpfs tmpfs rw\n\
2080 2511 0:9 /null /dev/null ro - devtmpfs devtmpfs rw\n\
2081 2511 0:9 /zero /dev/zero ro - devtmpfs devtmpfs rw\n\
2082 2511 0:9 /full /dev/full ro - devtmpfs devtmpfs rw\n\
2083 2511 0:9 /tty /dev/tty ro - devtmpfs devtmpfs rw\n\
2084 2511 0:9 /random /dev/random ro - devtmpfs devtmpfs rw\n\
2085 2511 0:9 /urandom /dev/urandom ro - devtmpfs devtmpfs rw\n\
2507 2086 0:165 / / ro - overlay overlay rw\n\
2508 2507 0:168 / /run ro - tmpfs tmpfs rw\n\
2509 2507 0:169 / /tmp ro - tmpfs tmpfs rw\n\
2510 2507 0:170 / /proc ro - proc proc rw\n\
2511 2507 0:171 / /dev ro - tmpfs tmpfs rw\n\
2512 2507 0:172 / /sys ro - sysfs sysfs rw\n\
2513 2507 0:173 / /var/tmp ro - tmpfs tmpfs rw\n\
2514 2511 0:174 / /dev/pts ro - devpts devpts rw\n\
2515 2511 0:167 / /dev/mqueue ro - mqueue mqueue rw\n\
2516 2512 0:31 / /sys/fs/cgroup ro - cgroup2 cgroup2 rw\n\
2517 2510 0:175 / /proc/acpi ro - tmpfs tmpfs rw\n\
2518 2510 0:175 / /proc/scsi ro - tmpfs tmpfs rw\n\
2519 2510 0:9 /null /proc/kcore ro - devtmpfs devtmpfs rw\n\
2520 2510 0:9 /null /proc/keys ro - devtmpfs devtmpfs rw\n\
2521 2510 0:9 /null /proc/latency_stats ro - devtmpfs devtmpfs rw\n\
2522 2512 0:175 / /sys/devices/virtual/powercap ro - tmpfs tmpfs rw\n\
2523 2510 0:9 /null /proc/timer_list ro - devtmpfs devtmpfs rw\n\
2524 2512 0:175 / /sys/firmware ro - tmpfs tmpfs rw\n\
2525 2512 0:175 / /sys/fs/selinux ro - tmpfs tmpfs rw\n\
2527 2510 0:9 /null /proc/interrupts ro - devtmpfs devtmpfs rw\n\
2528 2510 0:170 /asound /proc/asound ro - proc proc rw\n\
2529 2510 0:170 /bus /proc/bus ro - proc proc rw\n\
2530 2510 0:170 /fs /proc/fs ro - proc proc rw\n\
2531 2510 0:170 /irq /proc/irq ro - proc proc rw\n\
2532 2510 0:170 /sys /proc/sys ro - proc proc rw\n\
2533 2510 0:170 /sysrq-trigger /proc/sysrq-trigger ro - proc proc rw\n\
";

    /// KI-307: a mount Podman does not make (a `volumes` or `mounts` bind, a `devices` node, a bind
    /// under `/proc`, a point mounted twice) is refused with words that name it and where to look;
    /// the measured set passes and is the judged list.
    #[test]
    fn mounts_podman_does_not_make_are_refused() {
        use super::judge_mounts;
        // The host's devices as the measurement showed them: devtmpfs, cgroup2, the storage's
        // btrfs, the run root's tmpfs, the host's /dev/shm and a host sysfs.
        let host = ["0:9", "0:31", "0:38", "0:92", "0:28", "0:22"].map(str::to_owned);
        let probe = |extra: &str| format!("==> /proc/self/mountinfo <==\n{MOUNTINFO}{extra}");
        let judged = judge_mounts(&probe(""), &host).unwrap();
        assert_eq!(judged.as_array().unwrap().len(), 39);
        assert!(
            judged
                .as_array()
                .unwrap()
                .contains(&"/dev/null devtmpfs".into())
        );
        for (extra, shown) in [
            (
                "2078 2514 8:17 /ddf-tmp/hostile /ddf-cn-hostile-vol ro - ext4 /dev/sdb1 rw\n",
                "/ddf-cn-hostile-vol (ext4)",
            ),
            (
                "2079 2514 8:17 /ddf-tmp/hostile /ddf-cn-hostile-mount ro - btrfs /dev/sdb1 rw\n",
                "/ddf-cn-hostile-mount (btrfs)",
            ),
            (
                "2080 2516 0:5 /fuse /dev/fuse rw - devtmpfs devtmpfs rw\n",
                "/dev/fuse (devtmpfs)",
            ),
            (
                "2081 2514 8:17 /home/user/x /proc/kcore ro - ext4 /dev/sdb1 rw\n",
                "/proc/kcore (ext4)",
            ),
            (
                "2082 2516 0:5 /null /dev/null rw - devtmpfs devtmpfs rw\n",
                "/dev/null (devtmpfs)",
            ),
            (
                "2083 2507 0:92 /elsewhere/hostname /etc/hostname ro - tmpfs tmpfs rw\n",
                "/etc/hostname (tmpfs)",
            ),
        ] {
            let refused = judge_mounts(&probe(extra), &host).unwrap_err().to_string();
            assert!(
                refused.starts_with(super::MOUNT_REFUSAL) && refused.contains(shown),
                "{shown}: {refused}"
            );
        }
        // Lane CN closing, row 2: a host instance where Podman mounts its own (the reviewer's
        // `/dev/shm` volume; a host tmpfs at `/tmp` or `/run`; a host sysfs at `/sys`) matches by
        // point, type and root, and is refused for its host device; `/dev/shm` also by source.
        for (own, host_instance, shown) in [
            (
                "0:163 / /dev/shm ro - tmpfs shm rw",
                "0:28 / /dev/shm ro - tmpfs tmpfs rw",
                "/dev/shm (tmpfs, on host device 0:28)",
            ),
            (
                "0:168 / /run ro - tmpfs tmpfs rw",
                "0:28 / /run ro - tmpfs tmpfs rw",
                "/run (tmpfs, on host device 0:28)",
            ),
            (
                "0:169 / /tmp ro - tmpfs tmpfs rw",
                "0:28 / /tmp ro - tmpfs tmpfs rw",
                "/tmp (tmpfs, on host device 0:28)",
            ),
            (
                "0:172 / /sys ro - sysfs sysfs rw",
                "0:22 / /sys ro - sysfs sysfs rw",
                "/sys (sysfs, on host device 0:22)",
            ),
            (
                "0:163 / /dev/shm ro - tmpfs shm rw",
                "0:163 / /dev/shm ro - tmpfs tmpfs rw",
                "/dev/shm (tmpfs)",
            ),
        ] {
            let table = format!(
                "==> /proc/self/mountinfo <==\n{}",
                MOUNTINFO.replace(own, host_instance)
            );
            let refused = judge_mounts(&table, &host).unwrap_err().to_string();
            assert!(refused.contains(shown), "{shown}: {refused}");
        }
        assert!(
            judge_mounts("==> /proc/self/status <==\n", &host)
                .unwrap_err()
                .to_string()
                .contains("the probe container's mountinfo could not be read")
        );
    }

    /// A STATED LIMIT of KI-307 (open; lane CN ruling 3, row 1): a configuration's `volumes` entry at
    /// one of Podman's own file points whose source path ends as Podman's own does
    /// (`…/userdata/<name>`) passes both rules, on a host device as here (measured on Podman 6.2.1
    /// at `/etc/passwd`, `/etc/hostname` and `/run/secrets`). The day it is refused this test fails
    /// and says so.
    #[test]
    fn stated_limit_ki307_a_volume_ending_as_podmans_own_file_passes() {
        use super::judge_mounts;
        let host = ["0:9", "0:31", "0:38", "0:92", "0:28"].map(str::to_owned);
        let own = "1870 2507 0:92 /containers/overlay-containers/c0ffee/userdata/hostname /etc/hostname ro - tmpfs tmpfs rw";
        let hostile = "1870 2507 0:28 /ddf-cn/userdata/hostname /etc/hostname ro - tmpfs tmpfs rw";
        assert_eq!(MOUNTINFO.matches(own).count(), 1);
        let table = format!(
            "==> /proc/self/mountinfo <==\n{}",
            MOUNTINFO.replace(own, hostile)
        );
        assert!(
            judge_mounts(&table, &host).is_ok(),
            "KI-307's stated limit no longer holds: a volume ending as Podman's own file is refused now; close KI-307 and cut this test"
        );
    }

    /// Lane CN closing, row 4: a short first line the CLI shows whole ("error: " and it within 200
    /// bytes), then each mount point on a line of its own, at most ten, the rest counted.
    #[test]
    fn the_mount_refusal_names_each_point_on_a_line_of_its_own() {
        use super::{MOUNT_REFUSAL, judge_mounts};
        use std::fmt::Write as _;
        let host = ["0:9", "0:31", "0:38", "0:92"].map(str::to_owned);
        let probe = |extra: &str| format!("==> /proc/self/mountinfo <==\n{MOUNTINFO}{extra}");
        assert!(MOUNT_REFUSAL.len() + "error: ".len() <= 200);
        let foreign = |count: usize| {
            let mut lines = String::new();
            for i in 0..count {
                let _ = writeln!(
                    lines,
                    "{} 2514 8:17 /h /ddf-cn-{i} ro - ext4 /dev/sdb1 rw",
                    3000 + i
                );
            }
            lines
        };
        let two = judge_mounts(&probe(&foreign(2)), &host)
            .unwrap_err()
            .to_string();
        assert_eq!(
            two.lines().collect::<Vec<_>>(),
            [MOUNT_REFUSAL, "/ddf-cn-0 (ext4)", "/ddf-cn-1 (ext4)"]
        );
        let twelve = judge_mounts(&probe(&foreign(12)), &host)
            .unwrap_err()
            .to_string();
        let lines = twelve.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 12, "{twelve}");
        assert_eq!(lines[10], "/ddf-cn-9 (ext4)");
        assert_eq!(lines[11], "and 2 more");
    }

    /// Lane CN closing, row 1: the probe and a gate are started with the same Podman arguments but
    /// for the name, the gate's deadline, the controller's own volumes and each one's environment,
    /// working directory and command; `--init` and `--image-volume=ignore` are in both.
    #[test]
    fn the_probe_and_a_gate_share_their_podman_arguments() {
        let spec = Spec {
            name: "n",
            image: image(),
            rootless: &NULL,
            work: Path::new("/run/work"),
            source: Path::new("/run/src"),
            cargo_home: Some(Path::new("/run/home")),
            vendor: None,
            inner: &[],
            timeout_seconds: 1,
            network: false,
            mutation: false,
            fuzz: true,
        };
        let gate = printing(0).argv(&spec).unwrap();
        let probe = super::probe_args("n", image());
        let shared = |args: &[String]| {
            let from = args.iter().position(|a| a == "run").unwrap();
            let until = args.iter().position(|a| *a == image().id).unwrap();
            args[from..until]
                .iter()
                .filter(|a| {
                    ![
                        "--name=",
                        "--timeout=",
                        "--volume=",
                        "--tmpfs=",
                        "--env=",
                        "--workdir=",
                    ]
                    .iter()
                    .any(|part| a.starts_with(part))
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(shared(&gate), shared(&probe));
        for flag in ["--init", "--image-volume=ignore", "--name=n"] {
            assert!(probe.iter().any(|a| a == flag), "{flag}: {probe:?}");
        }
    }

    /// Lane CN closing, row 1: the init mount is recorded with its identity as the controller
    /// sees it, found through the controller's own mount of the same device.
    #[test]
    fn the_init_mount_is_recorded() {
        let probe = "==> /proc/self/mountinfo <==\n1794 2479 8:17 /ddf-tmp/init.sh /run/podman-init ro - ext4 /dev/sdb1 rw\n";
        let own = "40 1 8:17 / /var/mnt/storage rw - ext4 /dev/sdb1 rw\n41 1 8:17 /ddf-tmp /elsewhere rw - ext4 /dev/sdb1 rw\n";
        let record = super::init_record(probe, own);
        assert_eq!(record["device"], "8:17");
        assert_eq!(record["source_root"], "/ddf-tmp/init.sh");
        assert_eq!(record["controller_path"], "/elsewhere/init.sh");
        assert!(super::init_record("==> /proc/self/mountinfo <==\n", own).is_null());
    }

    /// Lane CN round 2, row 4: each of Podman's documented remote selectors is refused before
    /// a slot; a local runtime with other global flags is not.
    #[test]
    fn remote_selectors_are_refused() {
        use super::refuse_remote_selectors;
        let words = |line: &str| {
            line.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        refuse_remote_selectors(&words("/usr/bin/podman --log-level=warn"), &[]).unwrap();
        for (runtime, set, shown) in [
            (
                "/usr/bin/podman",
                &["CONTAINER_HOST"][..],
                "CONTAINER_HOST is set",
            ),
            (
                "/usr/bin/podman",
                &["CONTAINER_CONNECTION"][..],
                "CONTAINER_CONNECTION is set",
            ),
            ("/usr/bin/podman --remote", &[][..], "holds --remote"),
            ("/usr/bin/podman -r", &[][..], "holds -r"),
            ("/usr/bin/podman --url unix:///s", &[][..], "holds --url"),
            (
                "/usr/bin/podman --url=unix:///s",
                &[][..],
                "holds --url=unix:///s",
            ),
            (
                "/usr/bin/podman --connection other",
                &[][..],
                "holds --connection",
            ),
            ("/usr/bin/podman -c other", &[][..], "holds -c"),
            (
                "/usr/bin/podman-remote",
                &[][..],
                "names /usr/bin/podman-remote",
            ),
            (
                "/usr/local/bin/wrap podman-remote",
                &[][..],
                "names podman-remote",
            ),
        ] {
            let refused = refuse_remote_selectors(&words(runtime), set)
                .unwrap_err()
                .to_string();
            assert!(
                refused.contains(shown) && refused.contains("selects a remote Podman service"),
                "{runtime}: {refused}"
            );
        }
    }

    /// KI-023: the runtime's program is an absolute path, or a bare name found in an absolute
    /// `PATH` entry; a relative path is never run.
    #[test]
    fn a_relative_runtime_program_is_never_run() {
        for relative in ["./podman", "bin/podman", "podman/"] {
            let refused = Sandbox::with_runtime(vec![relative.into()], "i".into())
                .map_or_else(|e| e.to_string(), |_| "resolved".to_owned());
            assert!(
                refused.contains(
                    "neither an absolute path to an executable nor found in an absolute PATH entry"
                ),
                "{relative}: {refused}"
            );
        }
        let sandbox =
            Sandbox::with_runtime(vec!["/bin/sh".into(), "-c".into()], "i".into()).unwrap();
        assert_eq!(sandbox.runtime, ["/bin/sh", "-c"]);
    }

    /// An image whose declared environment holds an entry `--env` would read from the host (no
    /// value, or a pattern) is refused; the council's own image's entries are passed.
    #[test]
    fn image_environment_entries_are_name_equals_value() {
        use super::variable_name;
        crate::clean_rerun!(image_environment_entries_are_name_equals_value);
        for good in ["PATH", "container", "_X1", "LC_ALL"] {
            assert!(variable_name(good), "{good}");
        }
        for bad in ["", "1X", "HTTP*", "A-B", "A B", "A=B"] {
            assert!(!variable_name(bad), "{bad}");
        }
        if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            // Off Linux the runtime door refuses before a program starts (KI-454, lane MACX).
            assert!(
                matches!(printing(0).image(), Err(crate::ReviewFailure(words)) if words == crate::CHILD_PROGRAMS_REFUSAL),
                "the image inspection off Linux"
            );
            return;
        }
        let inspect = |out: &str| {
            Sandbox {
                runtime: vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    format!("printf '%s' '{out}'"),
                    "x".into(),
                ],
                image: "unused".into(),
            }
            .image()
            .map_or_else(
                |e| e.to_string(),
                |image| format!("{} {:?}", image.id, image.env),
            )
        };
        let id = "a".repeat(64);
        assert_eq!(
            inspect(&format!(r#"sha256:{id} ["PATH=/usr/bin","LANG=C.UTF-8"]"#)),
            format!(r#"{id} [("PATH", "/usr/bin"), ("LANG", "C.UTF-8")]"#)
        );
        assert_eq!(inspect(&format!("sha256:{id} null")), format!("{id} []"));
        assert!(inspect(&format!(r#"sha256:{id} ["HTTPS_PROXY"]"#)).contains("not NAME=value"));
        assert!(inspect(&format!(r#"sha256:{id} ["HTTP*=x"]"#)).contains("not NAME=value"));
        // Lane CN round 2, row 12: an environment that cannot be read is said to be that.
        assert!(inspect(&format!("sha256:{id}")).contains("declared environment"));
        assert!(inspect(&format!("sha256:{id} [not json")).contains("could not be read"));
        assert!(inspect("not-an-id []").contains("did not resolve to an image ID"));
    }
}

#[cfg(test)]
mod child_programs_tests {
    use super::Sandbox;
    use crate::child_programs_testing::{calls, make_stand_ins, off_linux};
    use crate::{CHILD_PROGRAMS_REFUSAL, ReviewFailure};

    /// Lane MACX (KI-454; Vesper's answer 0, Q4, door 3): off Linux the container runtime is not
    /// started, for a control command or the image inspection, each refused at the runtime's door
    /// with the one exact line; the runtime stand-in logs no call. Control, on Linux without the
    /// test seam: the same control command starts the stand-in, which logs it.
    #[test]
    fn the_runtime_door_refuses_off_linux() {
        crate::clean_rerun!(the_runtime_door_refuses_off_linux);
        let scratch = deep_diff_forge_testkit::Scratch::new("macx-runtime-door");
        let bin = scratch.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        make_stand_ins(&bin);
        let sandbox = Sandbox {
            runtime: vec![bin.join("podman").to_str().unwrap().to_owned()],
            image: "fake-gate".into(),
        };
        let image = off_linux(|| sandbox.image());
        let control = off_linux(|| sandbox.control(&["image", "inspect", "fake-gate"]));
        assert_eq!(
            calls(&bin, "podman"),
            Vec::<String>::new(),
            "the runtime stand-in was called off Linux"
        );
        match control {
            Err(ReviewFailure(words)) => {
                assert_eq!(words, CHILD_PROGRAMS_REFUSAL, "a control command");
            }
            Ok(answer) => panic!("the runtime answered off Linux: {answer:?}"),
        }
        match image {
            Err(ReviewFailure(words)) => {
                assert_eq!(words, CHILD_PROGRAMS_REFUSAL, "the image inspection");
            }
            Ok(image) => panic!("the image was inspected off Linux: {}", image.id),
        }
        if deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            let answer = sandbox.control(&["image", "inspect", "fake-gate"]).unwrap();
            assert!(
                answer.is_some_and(|(status, _)| status.success()),
                "control"
            );
            assert_eq!(
                calls(&bin, "podman"),
                ["image inspect fake-gate"],
                "control"
            );
        }
    }

    /// Lane GDOOR (KI-457; Vesper's answer 0, D6 and section 4, item 4): on Linux, the runtime's
    /// door refuses beside an inheritable descriptor and on each fault of the reading, before its
    /// command is made: the stand-in logs nothing; beside a close-on-exec pipe only, it runs.
    #[test]
    fn the_runtime_door_refuses_an_inherited_descriptor() {
        if !deep_diff_forge_testkit::COUNCIL_STARTS_PROGRAMS {
            return;
        }
        crate::clean_rerun!(the_runtime_door_refuses_an_inherited_descriptor);
        let scratch = deep_diff_forge_testkit::Scratch::new("gdoor-runtime-door");
        let bin = scratch.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        make_stand_ins(&bin);
        let sandbox = Sandbox {
            runtime: vec![bin.join("podman").to_str().unwrap().to_owned()],
            image: "fake-gate".into(),
        };
        crate::descriptors::testing::door_member(
            "the runtime's door",
            || {
                sandbox
                    .control(&["image", "inspect", "fake-gate"])
                    .map(drop)
                    .map_err(|ReviewFailure(words)| words)
            },
            || !calls(&bin, "podman").is_empty(),
            || {},
        );
    }
}
