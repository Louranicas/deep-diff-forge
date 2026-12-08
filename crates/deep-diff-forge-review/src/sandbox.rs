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
/// The most of a runtime control command's standard output the controller keeps.
const CONTROL_CAP: usize = 64 * 1024;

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
/// Podman's global flags the council passes on every call, after the runtime's own words (lane
/// GATE-MOUNTS, KI-381): an empty default-mounts file. Without it Podman copies the files a
/// `mounts.conf` names into a container's own `/run/secrets` (measured on Podman 6.2.1 through
/// `--default-mounts-file`; the user's and the system's `mounts.conf` by reading); with it Podman
/// mounts no `/run/secrets` at all, and of two such flags the last is used (measured on Podman
/// 6.2.1), so an operator's wrapper that passes its own earlier cannot undo it.
const GLOBAL: [&str; 1] = ["--default-mounts-file=/dev/null"];
/// The flag of [`GLOBAL`], which the operator's runtime words may not carry (KI-381).
const MOUNTS_FILE_FLAG: &str = "--default-mounts-file";
/// Refuse runtime words that carry the council's own global flag: the council passes its own empty
/// default-mounts file (KI-381).
fn refuse_own_global_flags(runtime: &[String]) -> Result<()> {
    match runtime.iter().skip(1).find(|word| {
        word.as_str() == MOUNTS_FILE_FLAG
            || word
                .strip_prefix(MOUNTS_FILE_FLAG)
                .is_some_and(|rest| rest.starts_with('='))
    }) {
        None => Ok(()),
        Some(word) => Err(ReviewFailure(format!(
            "gate sandbox refused: DDF_COUNCIL_PODMAN holds {}; the council passes its own empty default-mounts file, so that no mounts.conf copies host files into a gate: remove it",
            deep_diff_forge_core::display_safe(word)
        ))),
    }
}
pub(crate) struct Sandbox {
    runtime: Vec<String>,
    image: String,
    /// Podman's storage as measured by [`Sandbox::rootless`] for this gate command; every
    /// container's own files are bound to it (KI-307).
    store: std::cell::OnceCell<Store>,
}
/// Podman's storage (`podman info`): the graph root and the run root, each canonical as the
/// controller sees it, and the storage driver. A container's own files are
/// `<root>/<driver>-containers/<id>/userdata/<name>` under one of the two roots (measured on
/// Podman 6.2.1: `passwd` and `group` under the graph root, `hostname`, `.containerenv` and
/// `resolv.conf` under the run root).
#[derive(Clone, Debug)]
pub(crate) struct Store {
    graph_root: String,
    run_root: String,
    driver: String,
    /// `head` and `readlink`, found in absolute `PATH` entries: what `podman unshare` runs to
    /// read a container's own table and network namespace.
    head: String,
    readlink: String,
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
        refuse_own_global_flags(&runtime)?;
        Self::with_runtime(runtime, image)
    }
    /// Resolve the runtime's program to an absolute path once (KI-023): the gate command line
    /// starts it by that path, so neither it nor a control command looks in a relative `PATH`
    /// entry or the working directory.
    fn with_runtime(mut runtime: Vec<String>, image: String) -> Result<Self> {
        let program = crate::program(&runtime[0])
            .and_then(|path| path.to_str().map(str::to_owned))
            .ok_or_else(|| {
                ReviewFailure(format!(
                    "gate sandbox unavailable: the runtime {} is neither an absolute path to an executable nor found in an absolute PATH entry (a relative PATH entry is never searched)",
                    deep_diff_forge_core::display_safe(&runtime[0])
                ))
            })?;
        runtime[0] = program;
        Ok(Self {
            runtime,
            image,
            store: std::cell::OnceCell::new(),
        })
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "the gate-sandbox door: spawns the container runtime"
    )]
    fn command(&self) -> Command {
        let mut command = Command::new(&self.runtime[0]);
        command
            .args(&self.runtime[1..])
            .args(GLOBAL)
            .env_remove(crate::cli::RESTARTED_BY);
        command
    }
    /// The command line that starts a created, judged container by the id it was judged under
    /// and attaches to it: the job's supervised process (lane GATE-MOUNTS; ruling 1, row 2).
    pub(crate) fn start_argv(&self, id: &str) -> Vec<String> {
        let mut argv = self.runtime.clone();
        argv.extend(GLOBAL.map(str::to_owned));
        argv.extend(["start", "--attach", id].map(str::to_owned));
        argv
    }
    /// Remove the named container after `error`; when its removal is not proved, keep both
    /// causes: the error, then [`NOT_REMOVED`] with the container's exact name (lane
    /// GATE-MOUNTS; ruling 1, row 1).
    pub(crate) fn removed_after(&self, name: &str, error: ReviewFailure) -> ReviewFailure {
        match self.remove(name) {
            Ok(()) => error,
            Err(removal) if removal.0 == NOT_REMOVED => {
                ReviewFailure(format!("{error}\n{NOT_REMOVED}: {name}"))
            }
            Err(removal) => ReviewFailure(format!("{error}\n{NOT_REMOVED}: {name}: {removal}")),
        }
    }
    /// One runtime control command that must succeed in time: its standard output, or a refusal
    /// that names the step and the container. An answer that reached [`CONTROL_CAP`] is refused
    /// for its size whatever status the command then exits with: the stopped read can be the
    /// cause of that status (a writer that cannot flush exits non-zero, at a moment that depends
    /// on timing; measured on CI's arm64 runner, ruling 2, row 5). An answer of exactly that size
    /// is refused too, read whole: the read cannot tell it from a longer one, so the words say it
    /// reached the limit ("is larger than" was said of it, register KI-385).
    fn answered(&self, args: &[&str], name: &str) -> Result<Vec<u8>> {
        match self.control(args)? {
            Some((_, out)) if out.len() >= CONTROL_CAP => Err(ReviewFailure(format!(
                "gate sandbox refused: the answer of `podman {}` for the container {name} reached the controller's read limit ({CONTROL_CAP} bytes)",
                args[0]
            ))),
            Some((status, out)) if status.success() => Ok(out),
            Some((status, _)) => Err(ReviewFailure(format!(
                "gate sandbox unavailable: `podman {}` of the container {name} exited with {}",
                args[0],
                status
                    .code()
                    .map_or_else(|| "a signal".to_owned(), |code| format!("status {code}"))
            ))),
            None => Err(ReviewFailure(format!(
                "gate sandbox unavailable: `podman {}` of the container {name} did not answer in time",
                args[0]
            ))),
        }
    }
    /// Podman's storage, measured once per gate command (lane GATE-MOUNTS).
    fn measure_store(&self) -> Result<Store> {
        let answer = self
            .control(&[
                "info",
                "--format",
                "{{json .Store.GraphRoot}} {{json .Store.RunRoot}} {{json .Store.GraphDriverName}}",
            ])?
            .filter(|(status, _)| status.success())
            .map(|(_, out)| String::from_utf8_lossy(&out).into_owned());
        let (graph, run, driver) = parse_store(answer.as_deref()).ok_or_else(store_unreadable)?;
        let canonical = |root: &str| {
            std::fs::canonicalize(root)
                .ok()
                .and_then(|path| path.to_str().map(str::to_owned))
                .ok_or_else(store_unreadable)
        };
        let tool = |name: &str| {
            crate::program(name)
                .and_then(|path| path.to_str().map(str::to_owned))
                .ok_or_else(|| {
                    ReviewFailure(format!(
                        "gate sandbox refused: `{name}` is not found in an absolute PATH entry; the controller reads each container's own mount table through `podman unshare {name}`"
                    ))
                })
        };
        Ok(Store {
            graph_root: canonical(&graph)?,
            run_root: canonical(&run)?,
            driver,
            head: tool("head")?,
            readlink: tool("readlink")?,
        })
    }
    /// Create a container (`args` start with `create`), initialise it, and read its own mount
    /// table before anything of its image runs (lane GATE-MOUNTS): the id from `podman create`'s
    /// output, equal to `inspect`'s; the init process's `/proc/<pid>/mountinfo` and `cgroup` and
    /// its network namespace, each read through `podman unshare` (measured on Podman 6.2.1: equal
    /// to the controller's own read of the same files); the hooks the container's OCI
    /// configuration declares. On any failure the container is removed and proved gone.
    fn create_and_read(
        &self,
        name: &str,
        args: &[String],
        store: &Store,
        volumes: &[&str],
    ) -> Result<Own> {
        self.read_own(name, args, store, volumes)
            .map_err(|error| self.removed_after(name, error))
    }
    fn read_own(
        &self,
        name: &str,
        args: &[String],
        store: &Store,
        volumes: &[&str],
    ) -> Result<Own> {
        let created = self.answered(&args.iter().map(String::as_str).collect::<Vec<_>>(), name)?;
        let id = String::from_utf8_lossy(&created)
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .unwrap_or_default()
            .to_owned();
        require(
            is_container_id(&id),
            format!(
                "gate sandbox unavailable: `podman create` of the container {name} did not print a container id"
            ),
        )?;
        if let Err(error) = self.answered(&["init", name], name) {
            // A failed `init` (a host `/run` hides the init program: measured on Podman 6.2.1):
            // name what the container's OCI configuration binds from the host where Podman binds
            // nothing, if it can be read; else the step's own words.
            let foreign = declared_config(store, &id)
                .map(|config| foreign_binds(&config, volumes))
                .unwrap_or_default();
            return Err(if foreign.is_empty() {
                error
            } else {
                ReviewFailure(format!("{INIT_REFUSAL}\n{}", foreign.join("\n")))
            });
        }
        let inspected = self.answered(
            &["inspect", "--format", "{{.State.Pid}} {{.Id}}", name],
            name,
        )?;
        let inspected = String::from_utf8_lossy(&inspected);
        let (pid, same) = inspected.trim().split_once(' ').unwrap_or_default();
        require(
            !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) && pid != "0" && same == id,
            format!(
                "gate sandbox unavailable: `podman inspect` of the container {name} did not name its process and the id `podman create` printed"
            ),
        )?;
        let (mountinfo, cgroup) = (
            format!("/proc/{pid}/mountinfo"),
            format!("/proc/{pid}/cgroup"),
        );
        let table = self.answered(
            &[
                "unshare",
                &store.head,
                "-v",
                "-n",
                "100000",
                &mountinfo,
                &cgroup,
            ],
            name,
        )?;
        // `answered` refuses a table that reached the cap, whatever `head` then exits with.
        let table = String::from_utf8_lossy(&table).into_owned();
        let section = |file: &str| {
            probe_section(&table, file)
                .filter(|lines| !lines.is_empty())
                .map(|lines| lines.join("\n"))
        };
        let (Some(mounts), Some(cgroups)) = (section(&mountinfo), section(&cgroup)) else {
            return Err(unreadable("the container's own mount table or cgroup"));
        };
        // cgroup v2: the one line `0::<path>`, the path in the controller's cgroup namespace.
        let cgroup = cgroups
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .unwrap_or_default()
            .to_owned();
        let netns = self.answered(
            &["unshare", &store.readlink, &format!("/proc/{pid}/ns/net")],
            name,
        )?;
        Ok(Own {
            hooks: hooks_of(&declared_config(store, &id)?),
            id,
            mountinfo: mounts,
            cgroup,
            netns: String::from_utf8_lossy(&netns).trim().to_owned(),
        })
    }
    /// Create, initialise and judge a gate's own container before its command starts (lane
    /// GATE-MOUNTS). The job slot already exists. A failed check prevents the job command from
    /// starting. The two-line diagnostic prefixes rejection by the job's sandbox judge.
    /// Returns the command line that starts it and the record of what was judged.
    pub(crate) fn launch(&self, spec: &Spec<'_>) -> Result<(Vec<String>, serde_json::Value)> {
        let args = create_args(spec)?;
        let store = self.store.get().cloned().ok_or_else(|| {
            ReviewFailure(
                "gate sandbox refused: Podman's storage was not measured for this gate command"
                    .into(),
            )
        })?;
        let mine = own_mount_table()?;
        let located = |path: &Path| {
            std::fs::canonicalize(path)
                .ok()
                .and_then(|path| path.to_str().map(str::to_owned))
                .and_then(|path| locate(&mine, &path))
        };
        let mut volumes = vec![
            (WORK.to_owned(), located(spec.work)),
            (SOURCE.to_owned(), located(spec.source)),
        ];
        volumes.extend(
            spec.cargo_home
                .map(|home| (CARGO_HOME.to_owned(), located(home))),
        );
        volumes.extend(
            spec.vendor
                .map(|(vendor, _)| (VENDOR.to_owned(), located(vendor))),
        );
        let expect = Expect {
            network: spec.network,
            volumes,
            fuzz: spec.fuzz.then(|| format!("{SOURCE}/{FUZZ_ARTIFACTS}")),
        };
        let points = expect
            .volumes
            .iter()
            .map(|(point, _)| point.as_str())
            .collect::<Vec<_>>();
        let my_netns = own_netns()?;
        let own = self.create_and_read(spec.name, &args, &store, &points)?;
        let judged = judge_container(&own, &store, &mine, &my_netns, &expect).map_err(|error| {
            self.removed_after(spec.name, ReviewFailure(format!("{GATE_CHANGED}\n{error}")))
        })?;
        Ok((
            self.start_argv(&own.id),
            container_record(&own, &store, &judged, spec.network, &my_netns),
        ))
    }
    /// Run one runtime control command under [`CONTROL_DEADLINE`]; `None` means it did not finish.
    #[expect(
        clippy::disallowed_methods,
        reason = "the gate-sandbox door: polls and times the container"
    )]
    fn control(&self, args: &[&str]) -> Result<Option<(ExitStatus, Vec<u8>)>> {
        let mut child = self
            .command()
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
            let _ = stdout.take(CONTROL_CAP as u64).read_to_end(&mut bytes);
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
    /// environment is passed explicitly (every inherited source is switched off, see [`create_args`]).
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
        // Only a rootless Podman is asked to create the probe. Its own mount table is read and
        // judged after `init`, before anything of the image runs (KI-307, lane GATE-MOUNTS); then
        // it starts, and it is proved gone.
        let (probe, judged) = match &info {
            Some(answer) if answer.split_whitespace().next() == Some("true") => {
                let store = self.measure_store()?;
                let mine = own_mount_table()?;
                let own = self.create_and_read(&name, &args, &store, &[])?;
                let judged = own_netns().and_then(|netns| {
                    judge_container(&own, &store, &mine, &netns, &Expect::probe())
                });
                // A refused probe is removed; when that removal is not proved, both causes are
                // kept (ruling 1, row 1).
                let judged = judged.map_err(|error| self.removed_after(&name, error))?;
                let out = self.control(&["start", "--attach", &own.id]);
                self.remove(&name).map_err(|error| {
                    ReviewFailure(format!(
                        "gate sandbox unavailable: the rootless probe container {name}: {error}"
                    ))
                })?;
                let out = match out? {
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
                };
                let init = init_record(&own.mountinfo, &mine);
                let _ = self.store.set(store);
                (out, Some((judged, init)))
            }
            _ => (None, None),
        };
        let mut record = judge_rootless(uid, gid, info.as_deref(), probe.as_deref())?;
        if let Some((judged, init)) = judged {
            record["probe_mounts"] = judged;
            record["init"] = init;
        }
        Ok(record)
    }
    /// Remove a container that may outlive its killed client, then prove it is gone: `container exists`
    /// must answer 1 (no such container). Any other answer, or no answer in time, is a refusal.
    pub(crate) fn remove(&self, name: &str) -> Result<()> {
        // A container may already be gone; this step's own status is not evidence either way.
        let _ = self.control(&["rm", "--force", "--time", "0", name])?;
        let exists = self.control(&["container", "exists", name])?;
        require(
            exists.is_some_and(|(status, _)| status.code() == Some(1)),
            NOT_REMOVED,
        )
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
            "network": if spec.network { "private" } else { "none" },
            // Podman's own `/etc/hosts` is not mounted (`--no-hosts`, KI-382), nor any
            // `mounts.conf` content (an empty default-mounts file, KI-381).
            "hosts_file": "the image's own",
            "default_mounts_file": "empty",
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
/// (lane CN closing, row 1): `create` and every flag that can change a container's mount table or
/// its identity. A gate adds only its deadline (`--timeout`), the controller's own volumes, its
/// environment, working directory and command; the probe its environment and command. Every
/// container is created, initialised and judged on its own mount table before it starts (lane
/// GATE-MOUNTS). The one difference in what Podman mounts: the dependency-vendoring job has the
/// network (`network`, as `--network=private`, which overrides an operator's `netns = "host"`:
/// measured on Podman 6.2.1, KI-380), which adds Podman's own `/etc/resolv.conf`.
fn container_args(name: &str, network: bool) -> Vec<String> {
    // No `--rm`: the controller removes every container by name and proves it gone, and a
    // container whose `init` failed keeps its OCI configuration until then, for the refusal's
    // words (measured on Podman 6.2.1: with `--rm` a failed `init` removes it at once).
    let mut argv = ["create", "--pull=never"].map(str::to_owned).to_vec();
    argv.extend(ISOLATION.map(str::to_owned));
    argv.extend(
        [
            "--init",
            // An image's declared `VOLUME`s are not mounted (Podman's default makes an anonymous
            // volume for each).
            "--image-volume=ignore",
            // No `/etc/hosts` of Podman's: the image's own file (KI-382: an operator's
            // `base_hosts_file` is copied into Podman's, and Podman names the host's address there
            // as `host.containers.internal`; measured on Podman 6.2.1).
            "--no-hosts",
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
    argv.push(
        if network {
            "--network=private"
        } else {
            "--network=none"
        }
        .into(),
    );
    argv
}
/// A gate container's `podman create` arguments. `network` is only true for the controller's
/// dependency vendoring step. A host path to mount must be UTF-8 without `:` or `,`: `--volume`
/// splits its value at `:` and its options at `,`, so such a path would mount another directory
/// or add options.
pub(crate) fn create_args(spec: &Spec<'_>) -> Result<Vec<String>> {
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
    let mut argv = container_args(spec.name, spec.network);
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
/// cannot be told apart wrongly. Its mount table is read by the controller before it starts.
const PROBE_COMMAND: [&str; 7] = [
    "head",
    "-v",
    "-n",
    "100000",
    "/proc/self/status",
    "/proc/self/uid_map",
    "/proc/self/gid_map",
];
/// A container id as Podman prints it: 64 lowercase hexadecimal digits.
fn is_container_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
/// What the controller read of one container's own state after `podman init` (lane GATE-MOUNTS).
pub(crate) struct Own {
    /// The id `podman create` printed (and `inspect` repeated).
    id: String,
    /// The init process's `/proc/<pid>/mountinfo`.
    mountinfo: String,
    /// Its cgroup v2 path, as the controller's cgroup namespace names it.
    cgroup: String,
    /// Its network namespace (`net:[<inode>]`).
    netns: String,
    /// The kinds of OCI hooks its `config.json` declares.
    hooks: Vec<String>,
}
/// What a container's own table is judged against besides Podman's own mounts.
pub(crate) struct Expect {
    /// The networked vendoring job: Podman's own `/etc/resolv.conf` is accepted.
    network: bool,
    /// The controller's own volumes: each point with the device and source root its host path has
    /// in the controller's mount table (`None` when it could not be located: refused).
    volumes: Vec<(String, Option<(String, String)>)>,
    /// The fuzz gate's tmpfs point.
    fuzz: Option<String>,
}
impl Expect {
    /// The rootless probe: Podman's own mounts only.
    fn probe() -> Self {
        Self {
            network: false,
            volumes: Vec::new(),
            fuzz: None,
        }
    }
}
/// The source root a known mount may have.
#[derive(Clone, Copy)]
enum Root {
    /// Exactly this.
    Is(&'static str),
    /// This file of THIS container's own `userdata` directory in Podman's storage:
    /// `<graph or run root>/<driver>-containers/<id>/userdata/<name>`, on that root's device
    /// (KI-307, lane GATE-MOUNTS).
    Own(&'static str),
    /// This container's own cgroup, as the controller's cgroup namespace names it.
    Cgroup,
    /// Any: the init program, whatever path the runtime's configuration names (recorded).
    Any,
}
/// Any filesystem type: the container's own files bound from Podman's storage, whose type is the
/// host's.
const ANY_TYPE: &str = "";
/// Every mount Podman itself makes in a container created with the council's flags and no
/// `--volume` (KI-307), by mount point, filesystem type and source root, as measured on Podman
/// 6.2.1 (rootless, crun, cgroups v2, overlay storage; Fedora 45; lane GATE-MOUNTS: 38 mounts read
/// after `podman init`) and on Podman 5.7.0 (CI's Ubuntu runner, council job run 47745675396: 35,
/// the same less `/proc/asound`, `/sys/devices/virtual/powercap` and `/sys/fs/selinux`): the root and the special filesystems, the read-only container's tmpfs
/// directories, the container's own files, and the masks over `/proc` and `/sys`. Judged by point
/// and type, not by a path prefix, so a `devices` entry under `/dev` (measured: `/dev/fuse` as
/// `devtmpfs`) or a bind under `/proc` is refused. With `--no-hosts` and an empty default-mounts
/// file Podman mounts no `/etc/hosts` and no `/run/secrets` (measured on Podman 6.2.1), so a mount
/// at either is refused.
const PODMAN_MOUNTS: [(&str, &str, Root); 38] = [
    ("/", "overlay", Root::Is("/")),
    ("/proc", "proc", Root::Is("/")),
    ("/dev", "tmpfs", Root::Is("/")),
    ("/sys", "sysfs", Root::Is("/")),
    ("/dev/pts", "devpts", Root::Is("/")),
    ("/dev/mqueue", "mqueue", Root::Is("/")),
    ("/sys/fs/cgroup", "cgroup2", Root::Cgroup),
    ("/dev/shm", "tmpfs", Root::Is("/")),
    ("/run", "tmpfs", Root::Is("/")),
    ("/tmp", "tmpfs", Root::Is("/")),
    ("/var/tmp", "tmpfs", Root::Is("/")),
    ("/etc/hostname", "tmpfs", Root::Own("hostname")),
    ("/run/.containerenv", "tmpfs", Root::Own(".containerenv")),
    ("/etc/passwd", ANY_TYPE, Root::Own("passwd")),
    ("/etc/group", ANY_TYPE, Root::Own("group")),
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
/// Podman's own `/etc/resolv.conf`, in the networked vendoring container only (measured on Podman
/// 6.2.1: the one mount the network adds, under the run root).
const RESOLV_CONF: (&str, &str, Root) = ("/etc/resolv.conf", "tmpfs", Root::Own("resolv.conf"));
/// The init program's mount in the probe (`--init`, at `/run/podman-init`), with its identity as
/// the controller sees it: the path of that device and source root in the controller's own mount
/// table, and the file's device, inode, size, mode and owner there (lane CN closing, row 1). The
/// runtime's configuration names the program (`init_path`), so it is recorded, not verified.
fn init_record(table: &str, own: &str) -> serde_json::Value {
    use std::os::unix::fs::MetadataExt as _;
    let Some(fields) = table
        .lines()
        .map(|line| line.split(' ').collect::<Vec<_>>())
        .find(|fields| fields.get(4) == Some(&"/run/podman-init"))
    else {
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
/// The devices (`major:minor`) of a mount table: a container's mount on one of the controller's is
/// backed by the host.
fn devices(mountinfo: &str) -> Vec<String> {
    mountinfo
        .lines()
        .filter_map(|line| line.split(' ').nth(2))
        .map(str::to_owned)
        .collect()
}
/// The controller's own mount table.
fn own_mount_table() -> Result<String> {
    std::fs::read_to_string("/proc/self/mountinfo")
        .map_err(|_| unreadable("the controller's own mount table (/proc/self/mountinfo)"))
}
/// The controller's own network namespace (`net:[<inode>]`).
fn own_netns() -> Result<String> {
    std::fs::read_link("/proc/self/ns/net")
        .ok()
        .and_then(|link| link.to_str().map(str::to_owned))
        .ok_or_else(|| unreadable("the controller's own network namespace (/proc/self/ns/net)"))
}
/// A path as a mount table writes it: space, tab, newline and backslash as octal escapes.
fn escape_mount_path(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            ' ' => escaped.push_str("\\040"),
            '\t' => escaped.push_str("\\011"),
            '\n' => escaped.push_str("\\012"),
            '\\' => escaped.push_str("\\134"),
            c => escaped.push(c),
        }
    }
    escaped
}
/// The device and the source root within its filesystem of a canonical controller path, as the
/// controller's own mount table names them: through the mount whose point is the path's longest
/// prefix (of two at one point, the later, which covers the earlier). Measured on Fedora 45: the
/// graph root `/var/home/u/.local/share/containers/storage` is `/home/u/.local/…` on the btrfs
/// device whose mount at `/var/home` has the root `/home`.
fn locate(mountinfo: &str, path: &str) -> Option<(String, String)> {
    let path = escape_mount_path(path);
    let mut best: Option<(&str, &str, &str)> = None;
    for line in mountinfo.lines() {
        let fields = line.split(' ').collect::<Vec<_>>();
        let (Some(device), Some(root), Some(point)) = (fields.get(2), fields.get(3), fields.get(4))
        else {
            continue;
        };
        let under = *point == "/"
            || path == *point
            || path
                .strip_prefix(point)
                .is_some_and(|rest| rest.starts_with('/'));
        if under && best.is_none_or(|(_, _, longest)| point.len() >= longest.len()) {
            best = Some((device, root, point));
        }
    }
    let (device, root, point) = best?;
    let rest = if point == "/" {
        &path[..]
    } else {
        &path[point.len()..]
    };
    let within = match (root, rest) {
        ("/", "") => "/".to_owned(),
        ("/", rest) => rest.to_owned(),
        (root, rest) => format!("{root}{rest}"),
    };
    Some((device.to_owned(), within))
}
/// The source root of THIS container's own file `name` under one located root of Podman's storage.
fn own_file(root: &str, driver: &str, id: &str, name: &str) -> String {
    format!(
        "{}/{driver}-containers/{id}/userdata/{name}",
        root.trim_end_matches('/')
    )
}
/// `podman info`'s answer for the storage: three JSON strings (graph root, run root, driver).
/// `None` unless both roots are absolute and the driver is a plain word.
fn parse_store(answer: Option<&str>) -> Option<(String, String, String)> {
    let words = serde_json::Deserializer::from_str(answer?)
        .into_iter::<String>()
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;
    let [graph, run, driver] = &words[..] else {
        return None;
    };
    (graph.starts_with('/')
        && run.starts_with('/')
        && !driver.is_empty()
        && driver
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then(|| (graph.clone(), run.clone(), driver.clone()))
}
fn store_unreadable() -> ReviewFailure {
    ReviewFailure(
        "gate sandbox refused: Podman's storage (`podman info`: GraphRoot, RunRoot, GraphDriverName) could not be read, or a root does not exist on the controller, so a container's own files cannot be told from a configuration's".into(),
    )
}
/// How much of a container's OCI configuration the controller reads.
const OCI_CONFIG_CAP: u64 = 4 * 1024 * 1024;
/// THIS container's OCI configuration (`config.json`, written by `podman init`). Its bundle is
/// `<root>/<driver>-containers/<id>/userdata` under the graph root (measured on Podman 6.2.1) or
/// the run root; one that cannot be read is a refusal.
fn declared_config(store: &Store, id: &str) -> Result<serde_json::Value> {
    [&store.graph_root, &store.run_root]
        .into_iter()
        .map(|root| own_file(root, &store.driver, id, "config.json"))
        .find_map(|path| std::fs::File::open(path).ok())
        .and_then(|file| {
            let mut bytes = Vec::new();
            file.take(OCI_CONFIG_CAP).read_to_end(&mut bytes).ok()?;
            serde_json::from_slice::<serde_json::Value>(&bytes).ok()
        })
        .ok_or_else(|| unreadable("the container's OCI configuration (config.json)"))
}
/// The points where Podman itself binds a file or directory from the host (its own files, the
/// init program, the device nodes and the `/proc` masks): any other bind in a container's OCI
/// configuration is the configuration's or the controller's.
const PODMAN_BINDS: [&str; 18] = [
    // The container's own shm directory (`userdata/shm`), bound by Podman (measured on Podman
    // 6.2.1 in `config.json`).
    "/dev/shm",
    "/etc/passwd",
    "/etc/group",
    "/etc/hostname",
    "/run/.containerenv",
    "/etc/resolv.conf",
    "/run/podman-init",
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/tty",
    "/dev/random",
    "/dev/urandom",
    "/proc/kcore",
    "/proc/keys",
    "/proc/latency_stats",
    "/proc/timer_list",
    "/proc/interrupts",
];
/// The destinations a container's OCI configuration binds from the host where neither Podman
/// ([`PODMAN_BINDS`]) nor the controller (`volumes`) binds one, each shown safely.
fn foreign_binds(config: &serde_json::Value, volumes: &[&str]) -> Vec<String> {
    config["mounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|mount| {
            mount["type"] == "bind"
                || mount["options"]
                    .as_array()
                    .is_some_and(|options| options.iter().any(|o| o == "bind" || o == "rbind"))
        })
        .filter_map(|mount| mount["destination"].as_str())
        .filter(|point| !PODMAN_BINDS.contains(point) && !volumes.contains(point))
        .map(|point| {
            format!(
                "{} (a bind from the host)",
                deep_diff_forge_core::display_safe(point)
            )
        })
        .collect()
}
/// The first line of a refusal of a container whose `podman init` failed while its OCI
/// configuration binds host paths where Podman binds none (lane GATE-MOUNTS).
pub(crate) const INIT_REFUSAL: &str = "gate sandbox refused: a container's `podman init` failed, and its OCI configuration binds host paths where Podman binds none (the lines above); look in CONTAINERS_CONF*, containers.conf";
/// The kinds of OCI hooks a container's `config.json` declares (`prestart`, `createRuntime`,
/// `startContainer`, `poststart`, …): one with a non-empty list, or of any other shape. A hook runs
/// on the host or in the container outside the mount check, some of them after it (lane
/// GATE-MOUNTS).
fn hooks_of(config: &serde_json::Value) -> Vec<String> {
    match config.get("hooks") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Object(hooks)) => hooks
            .iter()
            .filter(|(_, list)| !(list.is_null() || list.as_array().is_some_and(Vec::is_empty)))
            .map(|(kind, _)| kind.clone())
            .collect(),
        Some(_) => vec!["hooks".to_owned()],
    }
}
/// The mounts Podman itself backs from the host whose source root names no container: the only
/// host-backed mounts outside a container's own files and cgroup (lane CN closing, row 2), each
/// with why it is on a host device; measured on Podman 6.2.1 (Fedora 45). Their point, type and
/// source root are judged by [`PODMAN_MOUNTS`] first.
const PODMAN_HOST_BACKED: [(&str, &str); 12] = [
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
        "/run/podman-init",
        "the init program the runtime's configuration names, from the host",
    ),
];
/// The source a known mount must name where Podman's own differs from what a host bind shows
/// (lane CN closing, row 2): Podman's own `/dev/shm` is `shm`, a host tmpfs `tmpfs`.
const PODMAN_SOURCES: [(&str, &str); 1] = [("/dev/shm", "shm")];
/// A network namespace as `readlink /proc/<pid>/ns/net` prints it: `net:[<digits>]`.
fn is_netns(answer: &str) -> bool {
    answer
        .strip_prefix("net:[")
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|inode| !inode.is_empty() && inode.bytes().all(|b| b.is_ascii_digit()))
}
/// Whether a cgroup v2 path names this container: a component `libpod-<id>` or
/// `libpod-<id>.<suffix>` (measured on Podman 6.2.1: `…/libpod-<id>.scope/container`).
fn names_container(cgroup: &str, id: &str) -> bool {
    let own = format!("libpod-{id}");
    cgroup.split('/').any(|component| {
        component == own
            || component
                .strip_prefix(&own)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}
/// Judge one container's own state, read after `podman init` (KI-307, lane GATE-MOUNTS): its
/// network namespace is not the controller's (KI-380); its OCI configuration declares no hook;
/// and every mount of its table is, at most once per point, either one of the controller's own
/// volumes at exactly the device and source root its host path has, or a mount Podman itself
/// makes ([`PODMAN_MOUNTS`]: point, type and source root, Podman's own files and cgroup bound to
/// THIS container; a host-backed one only at [`PODMAN_HOST_BACKED`]'s points). Returns the judged
/// list (`<point> <type>`), or a refusal naming the other mount points (escaped).
fn judge_container(
    own: &Own,
    store: &Store,
    mine: &str,
    my_netns: &str,
    expect: &Expect,
) -> Result<serde_json::Value> {
    require(
        is_netns(&own.netns),
        format!(
            "gate sandbox refused: the container's network namespace was read as {}, not net:[<inode>]",
            deep_diff_forge_core::display_safe(&own.netns)
        ),
    )?;
    require(
        names_container(&own.cgroup, &own.id),
        format!(
            "gate sandbox refused: the container's cgroup does not name it (libpod-<id>); an operator's containers.conf cgroups = \"disabled\" leaves a container in its caller's cgroup: remove it\n{}",
            deep_diff_forge_core::display_safe(&own.cgroup)
        ),
    )?;
    require(
        own.netns != my_netns,
        "gate sandbox refused: a container's network namespace is the controller's own (an operator's containers.conf netns = \"host\"?); look in CONTAINERS_CONF*, containers.conf",
    )?;
    if !own.hooks.is_empty() {
        return Err(ReviewFailure(format!(
            "gate sandbox refused: the container's OCI configuration declares hooks ({}), which run outside the mount check; look in hooks_dir of containers.conf and the OCI hooks directories",
            deep_diff_forge_core::display_safe(&own.hooks.join(", "))
        )));
    }
    let host = devices(mine);
    let roots = [&store.graph_root, &store.run_root]
        .into_iter()
        .filter_map(|root| locate(mine, root))
        .collect::<Vec<_>>();
    let mut points = Vec::new();
    let mut judged = Vec::new();
    let mut other = Vec::new();
    for line in own.mountinfo.lines().filter(|line| !line.trim().is_empty()) {
        let fields = line.split(' ').collect::<Vec<_>>();
        let separator = fields.iter().position(|field| *field == "-");
        let (Some(device), Some(root), Some(point), Some(kind), Some(source)) = (
            fields.get(2).copied(),
            fields.get(3).copied(),
            fields.get(4).copied(),
            separator.and_then(|at| fields.get(at + 1)).copied(),
            separator.and_then(|at| fields.get(at + 2)).copied(),
        ) else {
            other.push(line.to_owned());
            continue;
        };
        let first = !points.contains(&point);
        points.push(point);
        let mount = Mount {
            device,
            root,
            point,
            kind,
            source,
            host_backed: host.iter().any(|own| own == device),
        };
        let verdict = mount_verdict(&mount, own, store, &roots, expect);
        match verdict {
            Ok(()) if first => judged.push(format!("{point} {kind}")),
            Ok(()) => other.push(format!("{point} ({kind})")),
            Err(shown) => other.push(shown),
        }
    }
    if judged.is_empty() && other.is_empty() {
        return Err(unreadable("the container's own mount table"));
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
/// One mount of a container's own table, as [`judge_container`] reads it.
struct Mount<'a> {
    device: &'a str,
    root: &'a str,
    point: &'a str,
    kind: &'a str,
    source: &'a str,
    /// Its device is one of the controller's own mount table.
    host_backed: bool,
}
/// The verdict on one mount (see [`judge_container`]): accepted, or how the refusal shows it.
fn mount_verdict(
    mount: &Mount<'_>,
    own: &Own,
    store: &Store,
    roots: &[(String, String)],
    expect: &Expect,
) -> std::result::Result<(), String> {
    let Mount {
        device,
        root,
        point,
        kind,
        source,
        host_backed,
    } = *mount;
    if let Some((_, want)) = expect.volumes.iter().find(|(at, _)| at == point) {
        want.as_ref()
            .is_some_and(|(d, r)| d == device && r == root)
            .then_some(())
            .ok_or_else(|| format!("{point} ({kind}, not the controller's own volume)"))
    } else if expect.fuzz.as_deref() == Some(point) {
        (kind == "tmpfs" && !host_backed && root == "/")
            .then_some(())
            .ok_or_else(|| format!("{point} ({kind})"))
    } else if let Some((_, known_kind, rule)) = PODMAN_MOUNTS
        .iter()
        .chain(expect.network.then_some(&RESOLV_CONF))
        .find(|(at, _, _)| *at == point)
    {
        let kind_ok = known_kind.is_empty() || *known_kind == kind;
        match rule {
            Root::Own(name) => (kind_ok
                && roots.iter().any(|(d, r)| {
                    d == device && root == own_file(r, &store.driver, &own.id, name)
                }))
            .then_some(())
            .ok_or_else(|| {
                format!("{point} ({kind}, not this container's own file in Podman's storage)")
            }),
            Root::Cgroup => (kind_ok && root == own.cgroup)
                .then_some(())
                .ok_or_else(|| format!("{point} ({kind}, not this container's own cgroup)")),
            Root::Is(_) | Root::Any
                if host_backed && !PODMAN_HOST_BACKED.iter().any(|(at, _)| *at == point) =>
            {
                Err(format!("{point} ({kind}, on host device {device})"))
            }
            Root::Is(exact) => (kind_ok
                && root == *exact
                && PODMAN_SOURCES
                    .iter()
                    .all(|(at, named)| *at != point || *named == source))
            .then_some(())
            .ok_or_else(|| format!("{point} ({kind})")),
            Root::Any => kind_ok
                .then_some(())
                .ok_or_else(|| format!("{point} ({kind})")),
        }
    } else if host_backed {
        Err(format!("{point} ({kind}, on host device {device})"))
    } else {
        Err(format!("{point} ({kind})"))
    }
}
/// The record of a gate container's own judged state (lane GATE-MOUNTS): `environment.json`'s
/// `container`.
fn container_record(
    own: &Own,
    store: &Store,
    judged: &serde_json::Value,
    network: bool,
    controller_netns: &str,
) -> serde_json::Value {
    serde_json::json!({
        "id": own.id,
        "mounts": judged,
        "graph_root": store.graph_root,
        "run_root": store.run_root,
        "storage_driver": store.driver,
        "network_namespace": own.netns,
        "controller_network_namespace": controller_netns,
        "hooks": own.hooks,
        "resolv_conf": network.then_some("Podman's own, generated from the host's resolver configuration"),
    })
}
/// The mount refusal's first line (lane CN closing, row 4): what is refused and where to look, short
/// enough for the CLI to show whole; the set Podman makes is named with its release in the documents.
pub(crate) const MOUNT_REFUSAL: &str = "gate sandbox refused: mounts neither the controller nor Podman makes (the lines above); look in CONTAINERS_CONF*, containers.conf, or report one of Podman's own";
/// The first two lines of a rejection by a job's sandbox judge, after the job's slot exists (lane
/// GATE-MOUNTS; Astra's words, ruling 1, row 9, and ruling 2, row 1): the controller cannot
/// establish why the job's container failed its own check, only that it did. The offending point
/// or cause follows. The two-line diagnostic prefixes rejection by the job's sandbox judge; a
/// failed create, init or read of the job's container keeps its own words.
pub(crate) const GATE_CHANGED: &str = "gate sandbox refused: The probe passed. This job's container failed its own sandbox check before its command started. Its slot is spent.\nInspect the reason in jobs/<job>/sandbox-refusal.txt, correct the setup and prepare a new run.";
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
        for bad in ["/run/a:b", "/run/a,b", "/run/a:/etc:rw"] {
            assert!(
                super::create_args(&spec(bad)).is_err(),
                "{bad} reaches --volume"
            );
        }
        let argv = super::create_args(&spec("/run/work")).unwrap();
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
        for slot in 0..4 {
            let refused = super::create_args(&spec(slot)).map_or_else(
                |error| error.to_string(),
                |argv| format!("not refused: {argv:?}"),
            );
            assert!(
                refused.contains("a host path to mount is not UTF-8"),
                "a path that is not UTF-8 in mount slot {slot}: {refused}"
            );
        }
        // The control: the same spec with every slot UTF-8 is built.
        let argv = super::create_args(&spec(4)).unwrap();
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
            store: std::cell::OnceCell::new(),
        }
    }

    /// The controller keeps a runtime control command's stdout up to 64 KiB and no more: a
    /// runtime (or a descendant holding its pipe) cannot grow the controller's memory without
    /// bound, and output inside the bound reaches the caller whole.
    #[test]
    fn control_output_is_kept_whole_up_to_64_kib_and_no_further() {
        let (status, bytes) = printing(60_000).control(&[]).unwrap().unwrap();
        assert!(status.success(), "{status:?}");
        assert_eq!(bytes.len(), 60_000);
        let (_, bytes) = printing(200_000).control(&[]).unwrap().unwrap();
        assert_eq!(bytes.len(), 64 * 1024);
    }

    /// Ruling 2, row 5: an answer that reached the cap is refused for its size whatever the command
    /// then exits with; a failed status is reported as such only below the cap.
    #[test]
    fn an_answer_over_the_cap_is_refused_for_its_size_whatever_its_status() {
        let runtime = |script: &str| Sandbox {
            runtime: vec![
                "/bin/sh".into(),
                "-c".into(),
                script.into(),
                "fake-runtime".into(),
            ],
            image: "unused".into(),
            store: std::cell::OnceCell::new(),
        };
        let words = |script: &str| {
            runtime(script).answered(&["unshare"], "n").map_or_else(
                |e| e.to_string(),
                |out| format!("answered {} bytes", out.len()),
            )
        };
        for script in [
            "head -c 200000 /dev/zero",
            "head -c 200000 /dev/zero; exit 3",
            "head -c 200000 /dev/zero; kill -PIPE $$",
        ] {
            let said = words(script);
            assert!(
                said.contains("reached the controller's read limit (65536 bytes)"),
                "{script}: not refused for its size: {said}"
            );
        }
        // KI-385: exactly the cap with a successful status is refused by the same words (it
        // was "is larger than the controller reads"); one byte under it is answered
        let said = words("head -c 65536 /dev/zero");
        assert_eq!(
            said,
            "gate sandbox refused: the answer of `podman unshare` for the container n reached the controller's read limit (65536 bytes)",
            "exactly the cap: {} bytes said",
            said.len()
        );
        assert_eq!(words("head -c 65535 /dev/zero"), "answered 65535 bytes");
        let said = words("head -c 60000 /dev/zero; exit 3");
        assert!(said.contains("exited with status 3"), "{said}");
        assert_eq!(words("head -c 60000 /dev/zero"), "answered 60000 bytes");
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
            let argv = super::create_args(&spec).unwrap();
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

    /// A container's own mount table as the controller read it after `podman init` on Podman 6.2.1
    /// (KI-307, lane GATE-MOUNTS; options cut, the container id shortened to `c0ffee`, the
    /// account's home shortened; `--no-hosts` and an empty default-mounts file, so no `/etc/hosts`
    /// and no `/run/secrets`). The cgroup root is the container's cgroup as the controller's cgroup
    /// namespace names it.
    const MOUNTINFO: &str = "\
1870 2507 0:92 /containers/overlay-containers/c0ffee/userdata/hostname /etc/hostname ro - tmpfs tmpfs rw\n\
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
2516 2512 0:31 /user.slice/libpod-c0ffee.scope/container /sys/fs/cgroup ro - cgroup2 cgroup2 rw\n\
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
2452 3458 0:43 /usr/libexec/catatonit/catatonit /run/podman-init ro - overlay composefs ro\n\
";
    /// The controller's own mount table as the measurement showed it (shortened): the host's root,
    /// devtmpfs, cgroup2, the btrfs `/home` subvolume at `/var/home` (the graph root's device), the
    /// user's run directory on tmpfs (the run root's), the host's `/dev/shm`, sysfs and the scratch
    /// disk.
    const MINE: &str = "\
53 1 0:43 / / rw - overlay composefs ro\n\
20 53 0:9 / /dev rw - devtmpfs devtmpfs rw\n\
24 53 0:31 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw\n\
22 53 0:22 / /sys rw - sysfs sysfs rw\n\
42 20 0:28 / /dev/shm rw - tmpfs tmpfs rw\n\
80 53 0:38 /home /var/home rw - btrfs /dev/mapper/luks rw\n\
981 53 0:92 / /run/user/1000 rw - tmpfs tmpfs rw\n\
90 53 8:17 / /var/mnt/storage rw - ext4 /dev/sdb1 rw\n\
";
    const MY_NETNS: &str = "net:[4026531833]";
    fn store() -> super::Store {
        super::Store {
            graph_root: "/var/home/user/.local/share/containers/storage".into(),
            run_root: "/run/user/1000/containers".into(),
            driver: "overlay".into(),
            head: "/usr/bin/head".into(),
            readlink: "/usr/bin/readlink".into(),
        }
    }
    fn own(table: &str) -> super::Own {
        super::Own {
            id: "c0ffee".into(),
            mountinfo: table.into(),
            cgroup: "/user.slice/libpod-c0ffee.scope/container".into(),
            netns: "net:[4026535282]".into(),
            hooks: Vec::new(),
        }
    }
    /// Judge `table` as the probe's (no controller volumes, no network).
    fn judge(table: &str) -> crate::Result<serde_json::Value> {
        super::judge_container(
            &own(table),
            &store(),
            MINE,
            MY_NETNS,
            &super::Expect::probe(),
        )
    }
    fn refused(table: &str) -> String {
        judge(table).map_or_else(|e| e.to_string(), |judged| format!("not refused: {judged}"))
    }

    /// KI-307: a mount Podman does not make (a `volumes` or `mounts` bind, a `devices` node, a bind
    /// under `/proc`, a point mounted twice) is refused with words that name it and where to look;
    /// the measured set passes and is the judged list.
    #[test]
    fn mounts_podman_does_not_make_are_refused() {
        let judged = judge(MOUNTINFO).unwrap();
        assert_eq!(judged.as_array().unwrap().len(), 38);
        assert!(
            judged
                .as_array()
                .unwrap()
                .contains(&"/dev/null devtmpfs".into())
        );
        for (extra, shown) in [
            (
                "2078 2514 8:17 /ddf-tmp/hostile /ddf-cn-hostile-vol ro - ext4 /dev/sdb1 rw\n",
                "/ddf-cn-hostile-vol (ext4, on host device 8:17)",
            ),
            (
                "2079 2514 8:18 /ddf-tmp/hostile /ddf-cn-hostile-mount ro - btrfs /dev/sdc1 rw\n",
                "/ddf-cn-hostile-mount (btrfs)",
            ),
            (
                "2080 2516 0:9 /fuse /dev/fuse rw - devtmpfs devtmpfs rw\n",
                "/dev/fuse (devtmpfs, on host device 0:9)",
            ),
            (
                "2081 2514 8:17 /home/user/x /proc/kcore ro - ext4 /dev/sdb1 rw\n",
                "/proc/kcore (ext4)",
            ),
            (
                "2082 2516 0:9 /null /dev/null rw - devtmpfs devtmpfs rw\n",
                "/dev/null (devtmpfs)",
            ),
            (
                "2083 2507 0:92 /elsewhere/hostname /etc/hostname ro - tmpfs tmpfs rw\n",
                "/etc/hostname (tmpfs",
            ),
            // `--no-hosts` and an empty default-mounts file: Podman mounts neither point, so any
            // mount there is the configuration's (KI-381, KI-382).
            (
                "2084 2507 0:92 /containers/overlay-containers/c0ffee/userdata/hosts /etc/hosts ro - tmpfs tmpfs rw\n",
                "/etc/hosts (tmpfs, on host device 0:92)",
            ),
            (
                "2085 2508 0:92 /containers/overlay-containers/c0ffee/userdata/run/secrets /run/secrets ro - tmpfs tmpfs rw\n",
                "/run/secrets (tmpfs, on host device 0:92)",
            ),
            // `/etc/resolv.conf` is Podman's own only in the networked vendoring container.
            (
                "2086 2507 0:92 /containers/overlay-containers/c0ffee/userdata/resolv.conf /etc/resolv.conf ro - tmpfs tmpfs rw\n",
                "/etc/resolv.conf (tmpfs, on host device 0:92)",
            ),
        ] {
            let refused = refused(&format!("{MOUNTINFO}{extra}"));
            assert!(
                refused.starts_with(super::MOUNT_REFUSAL) && refused.contains(shown),
                "{shown}: {refused}"
            );
        }
        assert!(
            judge("")
                .unwrap_err()
                .to_string()
                .contains("the container's own mount table could not be read")
        );
    }

    /// Lane CN closing, row 2: a host instance where Podman mounts its own (the reviewer's
    /// `/dev/shm` volume; a host tmpfs at `/tmp` or `/run`; a host sysfs at `/sys`) matches by
    /// point, type and root, and is refused for its host device; `/dev/shm` also by source. Also
    /// refused: a cgroup that is not this container's, and a second init mount.
    #[test]
    fn host_instances_where_podman_mounts_its_own_are_refused() {
        for (own_line, host_instance, shown) in [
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
                "0:170 /sys /proc/sys ro - proc proc rw",
                "0:22 /sys /proc/sys ro - proc proc rw",
                "/proc/sys (proc, on host device 0:22)",
            ),
            (
                "0:163 / /dev/shm ro - tmpfs shm rw",
                "0:163 / /dev/shm ro - tmpfs tmpfs rw",
                "/dev/shm (tmpfs)",
            ),
            // The cgroup root from inside a container's own cgroup namespace (`/`) is the whole
            // hierarchy when the controller reads it: not this container's own cgroup.
            (
                "0:31 /user.slice/libpod-c0ffee.scope/container /sys/fs/cgroup",
                "0:31 / /sys/fs/cgroup",
                "/sys/fs/cgroup (cgroup2, not this container's own cgroup)",
            ),
            (
                "0:31 /user.slice/libpod-c0ffee.scope/container /sys/fs/cgroup",
                "0:31 /user.slice/libpod-0dd.scope/container /sys/fs/cgroup",
                "/sys/fs/cgroup (cgroup2, not this container's own cgroup)",
            ),
        ] {
            assert_eq!(MOUNTINFO.matches(own_line).count(), 1, "{own_line}");
            let refused = refused(&MOUNTINFO.replace(own_line, host_instance));
            assert!(refused.contains(shown), "{shown}: {refused}");
        }
        // A second init mount (the CN lane's "an unjudged init").
        let refused = refused(&format!(
            "{MOUNTINFO}2453 3458 0:43 /usr/libexec/catatonit/catatonit /run/podman-init ro - overlay composefs ro\n"
        ));
        assert!(refused.contains("/run/podman-init (overlay)"), "{refused}");
    }

    /// KI-307 (closed by lane GATE-MOUNTS; this replaces the stated-limit test of 0.11.2): at each
    /// of Podman's own file points, a mount is accepted only when it is THIS container's own file
    /// under the graph root or the run root. A host file whose path merely ends as Podman's own does
    /// (`…/userdata/<name>`, the measured way past 0.11.2's check) and another container's real
    /// Podman file are refused, by the point's name. The control: this container's own passes.
    #[test]
    fn podmans_own_files_are_bound_to_this_container() {
        for (point, own_line) in [
            (
                "/etc/passwd",
                "0:38 /home/user/.local/share/containers/storage/overlay-containers/c0ffee/userdata/passwd /etc/passwd ro - btrfs",
            ),
            (
                "/etc/group",
                "0:38 /home/user/.local/share/containers/storage/overlay-containers/c0ffee/userdata/group /etc/group ro - btrfs",
            ),
            (
                "/etc/hostname",
                "0:92 /containers/overlay-containers/c0ffee/userdata/hostname /etc/hostname ro - tmpfs",
            ),
            (
                "/run/.containerenv",
                "0:92 /containers/overlay-containers/c0ffee/userdata/.containerenv /run/.containerenv ro - tmpfs",
            ),
        ] {
            assert_eq!(MOUNTINFO.matches(own_line).count(), 1, "{own_line}");
            let name = own_line
                .split(' ')
                .nth(1)
                .unwrap()
                .rsplit_once("/userdata/")
                .unwrap()
                .1;
            let kind = own_line.rsplit(' ').next().unwrap();
            let shown =
                format!("{point} ({kind}, not this container's own file in Podman's storage)");
            // A host file on a host device whose path ends as Podman's own (measured on 0.11.2:
            // `/ddf-gm-hostile/userdata/<name>` on the host's /dev/shm, `/ddf-tmp/…` on the
            // scratch disk); and another container's real file in the same store.
            for hostile in [
                format!("0:28 /ddf-gm-hostile/userdata/{name} {point} ro - {kind}"),
                format!("8:17 /ddf-tmp/w113GATEMOUNTS/hostile/userdata/{name} {point} ro - {kind}"),
                own_line.replace("/c0ffee/", "/0c68ad57/"),
                // The right file of this container, on the other root's device.
                own_line
                    .replace("0:38 ", "0:92 ")
                    .replace("0:92 /containers", "0:38 /containers"),
            ] {
                let refused = refused(&MOUNTINFO.replace(own_line, &hostile));
                assert!(
                    refused.starts_with(super::MOUNT_REFUSAL) && refused.contains(&shown),
                    "{hostile}: {refused}"
                );
            }
        }
        // Either root serves either file: a release that keeps `passwd` under the run root still
        // passes (both are Podman's own directories of this container).
        let moved = MOUNTINFO.replace(
            "0:38 /home/user/.local/share/containers/storage/overlay-containers/c0ffee/userdata/passwd /etc/passwd ro - btrfs",
            "0:92 /containers/overlay-containers/c0ffee/userdata/passwd /etc/passwd ro - tmpfs",
        );
        assert!(judge(&moved).is_ok(), "{}", refused(&moved));
        // The type 0.11.2 measured stays required (rule 7): a run root on disk is refused.
        let on_disk = MOUNTINFO.replace(
            "0:92 /containers/overlay-containers/c0ffee/userdata/hostname /etc/hostname ro - tmpfs",
            "0:92 /containers/overlay-containers/c0ffee/userdata/hostname /etc/hostname ro - ext4",
        );
        assert!(refused(&on_disk).contains("/etc/hostname (ext4, not this container's own file"));
    }

    /// Lane GATE-MOUNTS: a gate's own table is judged with the controller's own volumes at exactly
    /// the device and source root of the host paths it passed; the fuzz tmpfs is a tmpfs that is
    /// not host-backed; the networked vendoring container's `/etc/resolv.conf` is its own file.
    #[test]
    fn a_gate_table_holds_the_controllers_volumes_exactly() {
        use super::{Expect, judge_container, locate};
        let work = locate(MINE, "/var/mnt/storage/run/jobs/gate-tests/work");
        assert_eq!(
            work,
            Some(("8:17".into(), "/run/jobs/gate-tests/work".into()))
        );
        let gate = |network: bool, fuzz: bool| Expect {
            network,
            volumes: vec![("/work".into(), work.clone())],
            fuzz: fuzz.then(|| "/src/fuzz/artifacts".to_owned()),
        };
        let line = "3001 2507 8:17 /run/jobs/gate-tests/work /work rw - ext4 /dev/sdb1 rw\n";
        let table = format!("{MOUNTINFO}{line}");
        let ok = |table: &str, expect: &Expect| {
            judge_container(&own(table), &store(), MINE, MY_NETNS, expect)
                .map(|judged| judged.as_array().unwrap().len())
                .map_err(|e| e.to_string())
        };
        assert_eq!(ok(&table, &gate(false, false)), Ok(39));
        // Another job's directory, or one that could not be located, at `/work`.
        for expect in [
            Expect {
                volumes: vec![(
                    "/work".into(),
                    locate(MINE, "/var/mnt/storage/run/jobs/gate-check/work"),
                )],
                ..gate(false, false)
            },
            Expect {
                volumes: vec![("/work".into(), None)],
                ..gate(false, false)
            },
        ] {
            let refused = ok(&table, &expect)
                .err()
                .unwrap_or_else(|| "not refused".to_owned());
            assert!(
                refused.contains("/work (ext4, not the controller's own volume)"),
                "{refused}"
            );
        }
        // The fuzz tmpfs: a tmpfs Podman made, never a host one.
        let fuzz = "3002 3001 0:200 / /src/fuzz/artifacts rw - tmpfs tmpfs rw\n";
        assert_eq!(ok(&format!("{table}{fuzz}"), &gate(false, true)), Ok(40));
        let host_fuzz = fuzz.replace("0:200", "0:28");
        assert!(
            ok(&format!("{table}{host_fuzz}"), &gate(false, true))
                .err()
                .unwrap_or_else(|| "not refused".to_owned())
                .contains("/src/fuzz/artifacts (tmpfs)"),
            "a host tmpfs at the fuzz point was not refused"
        );
        assert!(ok(&format!("{table}{fuzz}"), &gate(false, false)).is_err());
        // The networked vendoring container: its own resolv.conf passes; another's does not.
        let resolv = "3003 2507 0:92 /containers/overlay-containers/c0ffee/userdata/resolv.conf /etc/resolv.conf ro - tmpfs tmpfs rw\n";
        assert_eq!(ok(&format!("{table}{resolv}"), &gate(true, false)), Ok(40));
        let theirs = resolv.replace("/c0ffee/", "/0c68ad57/");
        assert!(
            ok(&format!("{table}{theirs}"), &gate(true, false))
                .err()
                .unwrap_or_else(|| "not refused".to_owned())
                .contains("/etc/resolv.conf (tmpfs, not this container's own file"),
            "another container's resolv.conf was not refused"
        );
    }

    /// KI-380 and the hooks (lane GATE-MOUNTS): a container in the controller's own network
    /// namespace is refused, as is one whose OCI configuration declares a hook.
    #[test]
    fn the_host_network_and_declared_hooks_are_refused() {
        use super::{Expect, hooks_of, judge_container};
        let mut shared = own(MOUNTINFO);
        shared.netns = MY_NETNS.into();
        let refused = judge_container(&shared, &store(), MINE, MY_NETNS, &Expect::probe())
            .map_or_else(|e| e.to_string(), |ok| format!("not refused: {ok}"));
        assert!(
            refused.contains("network namespace is the controller's own"),
            "{refused}"
        );
        let mut hooked = own(MOUNTINFO);
        hooked.hooks = vec!["prestart".into()];
        let refused = judge_container(&hooked, &store(), MINE, MY_NETNS, &Expect::probe())
            .map_or_else(|e| e.to_string(), |ok| format!("not refused: {ok}"));
        assert!(refused.contains("declares hooks (prestart)"), "{refused}");
        // Ruling 1, row 3: the namespace answer has the shape `net:[<digits>]`, and the cgroup names
        // this container (measured on Podman 6.2.1: `…/libpod-<id>.scope/container`; under an
        // operator's `cgroups = "disabled"` the caller's own cgroup, which names no container).
        for bad in ["", "net:[]", "net:[12a]", "mnt:[4026531833]", "net:[1] "] {
            let mut odd = own(MOUNTINFO);
            odd.netns = bad.into();
            let refused = judge_container(&odd, &store(), MINE, MY_NETNS, &Expect::probe())
                .map_or_else(|e| e.to_string(), |ok| format!("not refused: {ok}"));
            assert!(refused.contains("not net:[<inode>]"), "{bad:?}: {refused}");
        }
        for (cgroup, names) in [
            ("/user.slice/libpod-c0ffee.scope/container", true),
            ("/libpod_parent/libpod-c0ffee", true),
            ("/user.slice/libpod-c0ffee0.scope/container", false),
            ("/user.slice/libpod-0dd.scope/container", false),
            (
                "/user.slice/user-1000.slice/user@1000.service/app.slice/app-ghostty-surface-transient-44827.scope",
                false,
            ),
        ] {
            assert_eq!(super::names_container(cgroup, "c0ffee"), names, "{cgroup}");
        }
        let mut disabled = own(&MOUNTINFO.replace(
            "/user.slice/libpod-c0ffee.scope/container /sys/fs/cgroup",
            "/user.slice/app.slice/app-x.scope /sys/fs/cgroup",
        ));
        disabled.cgroup = "/user.slice/app.slice/app-x.scope".into();
        let refused = judge_container(&disabled, &store(), MINE, MY_NETNS, &Expect::probe())
            .map_or_else(|e| e.to_string(), |ok| format!("not refused: {ok}"));
        assert!(
            refused.contains("does not name it (libpod-<id>)"),
            "{refused}"
        );
        // A failed `init`: the binds of its OCI configuration where Podman binds none are named
        // (as Podman 6.2.1 wrote it for a host `/run` volume: `/run` a bind, Podman's own files and
        // the init binds too), the controller's volumes excepted.
        let config = serde_json::json!({"mounts": [
            {"destination": "/run", "type": "bind", "source": "/run", "options": ["rbind", "ro"]},
            {"destination": "/tmp", "type": "tmpfs", "source": "tmpfs"},
            {"destination": "/dev/shm", "type": "bind", "source": "/x/userdata/shm", "options": ["bind"]},
            {"destination": "/run/podman-init", "type": "bind", "source": "/usr/libexec/podman/catatonit"},
            {"destination": "/etc/passwd", "type": "bind", "source": "/x/userdata/passwd"},
            {"destination": "/work", "type": "bind", "source": "/run/jobs/work"},
            {"destination": "/ddf\nx", "options": ["bind"]},
        ]});
        assert_eq!(
            super::foreign_binds(&config, &["/work"]),
            [
                "/run (a bind from the host)",
                "/ddf\\x0ax (a bind from the host)"
            ]
        );
        assert_eq!(
            super::foreign_binds(&serde_json::json!({}), &[]),
            Vec::<String>::new()
        );
        assert!(super::INIT_REFUSAL.len() + "error: ".len() <= 200);
        // What counts as a declared hook in `config.json`.
        for (config, kinds) in [
            (serde_json::json!({}), Vec::<&str>::new()),
            (serde_json::json!({"hooks": null}), vec![]),
            (serde_json::json!({"hooks": {"prestart": []}}), vec![]),
            (
                serde_json::json!({"hooks": {"prestart": [], "startContainer": [{"path": "/x"}]}}),
                vec!["startContainer"],
            ),
            (
                serde_json::json!({"hooks": {"poststart": {}}}),
                vec!["poststart"],
            ),
            (serde_json::json!({"hooks": "x"}), vec!["hooks"]),
        ] {
            assert_eq!(hooks_of(&config), kinds, "{config}");
        }
    }

    /// Lane GATE-MOUNTS: Podman's storage answer, and where a path is in the controller's table.
    #[test]
    fn the_store_is_read_and_located() {
        use super::{locate, parse_store};
        assert_eq!(
            parse_store(Some(
                r#""/var/home/u/s" "/run/user/1000/containers" "overlay""#
            )),
            Some((
                "/var/home/u/s".into(),
                "/run/user/1000/containers".into(),
                "overlay".into()
            ))
        );
        for bad in [
            None,
            Some(""),
            Some(r#""rel/s" "/r" "overlay""#),
            Some(r#""/g" "/r""#),
            Some(r#""/g" "/r" "over lay""#),
            Some(r#""/g" "/r" "overlay" "x""#),
            Some("not json"),
        ] {
            assert_eq!(parse_store(bad), None, "{bad:?}");
        }
        // The graph root on the btrfs subvolume mounted at /var/home (root /home); the run root on
        // the tmpfs at /run/user/1000; the longest mount point wins.
        assert_eq!(
            locate(MINE, "/var/home/user/.local/share/containers/storage"),
            Some((
                "0:38".into(),
                "/home/user/.local/share/containers/storage".into()
            ))
        );
        assert_eq!(
            locate(MINE, "/run/user/1000/containers"),
            Some(("0:92".into(), "/containers".into()))
        );
        assert_eq!(
            locate(MINE, "/run/user/1000"),
            Some(("0:92".into(), "/".into()))
        );
        assert_eq!(
            locate(MINE, "/usr/bin"),
            Some(("0:43".into(), "/usr/bin".into()))
        );
        // A path with a space, as the mount table escapes it.
        assert_eq!(
            locate(MINE, "/var/mnt/storage/a b"),
            Some(("8:17".into(), "/a\\040b".into()))
        );
        // `/var/homework` is not under the mount at `/var/home`.
        assert_eq!(
            locate(MINE, "/var/homework"),
            Some(("0:43".into(), "/var/homework".into()))
        );
    }

    /// KI-381: the operator's runtime words may not carry the council's own global flag.
    #[test]
    fn the_operators_default_mounts_file_is_refused() {
        use super::refuse_own_global_flags;
        let words = |line: &str| {
            line.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        refuse_own_global_flags(&words("/usr/bin/podman --log-level=warn")).unwrap();
        refuse_own_global_flags(&words("/usr/bin/podman --default-mounts-filex")).unwrap();
        for runtime in [
            "/usr/bin/podman --default-mounts-file=/etc/x",
            "/usr/bin/podman --default-mounts-file /etc/x",
        ] {
            let refused = refuse_own_global_flags(&words(runtime))
                .unwrap_err()
                .to_string();
            assert!(
                refused.contains("DDF_COUNCIL_PODMAN holds --default-mounts-file")
                    && refused.contains("remove it"),
                "{runtime}: {refused}"
            );
        }
        // The council's own goes on every call, after the runtime's words.
        let sandbox = printing(0);
        assert_eq!(
            sandbox.start_argv("n")[4..],
            ["--default-mounts-file=/dev/null", "start", "--attach", "n"]
        );
    }

    /// Lane CN closing, row 4: a short first line the CLI shows whole ("error: " and it within 200
    /// bytes), then each mount point on a line of its own, at most ten, the rest counted.
    #[test]
    fn the_mount_refusal_names_each_point_on_a_line_of_its_own() {
        use super::{GATE_CHANGED, MOUNT_REFUSAL};
        use std::fmt::Write as _;
        assert!(MOUNT_REFUSAL.len() + "error: ".len() <= 200);
        // Astra's words (ruling 1, row 9), two lines each within what the CLI shows.
        assert!(
            GATE_CHANGED
                .lines()
                .all(|line| line.len() + "error: ".len() <= 200)
        );
        assert!(GATE_CHANGED.contains("The probe passed. This job's container failed its own sandbox check before its command started. Its slot is spent.\nInspect the reason in jobs/<job>/sandbox-refusal.txt, correct the setup and prepare a new run."));
        let foreign = |count: usize| {
            let mut lines = String::new();
            for i in 0..count {
                let _ = writeln!(
                    lines,
                    "{} 2514 8:18 /h /ddf-cn-{i} ro - ext4 /dev/sdc1 rw",
                    3000 + i
                );
            }
            lines
        };
        let two = refused(&format!("{MOUNTINFO}{}", foreign(2)));
        assert_eq!(
            two.lines().collect::<Vec<_>>(),
            [MOUNT_REFUSAL, "/ddf-cn-0 (ext4)", "/ddf-cn-1 (ext4)"]
        );
        let twelve = refused(&format!("{MOUNTINFO}{}", foreign(12)));
        let lines = twelve.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 12, "{twelve}");
        assert_eq!(lines[10], "/ddf-cn-9 (ext4)");
        assert_eq!(lines[11], "and 2 more");
    }

    /// Lane CN closing, row 1, and lane GATE-MOUNTS: the probe and a gate are created with the same
    /// Podman arguments but for the name, the gate's deadline, the controller's own volumes and
    /// each one's environment, working directory and command; `--init`, `--image-volume=ignore`
    /// and `--no-hosts` are in both. The networked job differs only in `--network=private`.
    #[test]
    fn the_probe_and_a_gate_share_their_podman_arguments() {
        let spec = |network: bool| Spec {
            name: "n",
            image: image(),
            rootless: &NULL,
            work: Path::new("/run/work"),
            source: Path::new("/run/src"),
            cargo_home: Some(Path::new("/run/home")),
            vendor: None,
            inner: &[],
            timeout_seconds: 1,
            network,
            mutation: false,
            fuzz: true,
        };
        let probe = super::probe_args("n", image());
        let shared = |args: &[String]| {
            let from = args.iter().position(|a| a == "create").unwrap();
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
        let gate = super::create_args(&spec(false)).unwrap();
        assert_eq!(shared(&gate), shared(&probe));
        for flag in [
            "--init",
            "--image-volume=ignore",
            "--no-hosts",
            "--network=none",
            "--name=n",
        ] {
            assert!(probe.iter().any(|a| a == flag), "{flag}: {probe:?}");
        }
        let networked = super::create_args(&spec(true)).unwrap();
        assert_eq!(
            shared(&networked),
            shared(&probe)
                .into_iter()
                .map(|a| if a == "--network=none" {
                    "--network=private".to_owned()
                } else {
                    a
                })
                .collect::<Vec<_>>()
        );
    }

    /// Lane CN closing, row 1: the init mount is recorded with its identity as the controller
    /// sees it, found through the controller's own mount of the same device.
    #[test]
    fn the_init_mount_is_recorded() {
        let table = "1794 2479 8:17 /ddf-tmp/init.sh /run/podman-init ro - ext4 /dev/sdb1 rw\n";
        let own = "40 1 8:17 / /var/mnt/storage rw - ext4 /dev/sdb1 rw\n41 1 8:17 /ddf-tmp /elsewhere rw - ext4 /dev/sdb1 rw\n";
        let record = super::init_record(table, own);
        assert_eq!(record["device"], "8:17");
        assert_eq!(record["source_root"], "/ddf-tmp/init.sh");
        assert_eq!(record["controller_path"], "/elsewhere/init.sh");
        assert!(super::init_record("", own).is_null());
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
        for good in ["PATH", "container", "_X1", "LC_ALL"] {
            assert!(variable_name(good), "{good}");
        }
        for bad in ["", "1X", "HTTP*", "A-B", "A B", "A=B"] {
            assert!(!variable_name(bad), "{bad}");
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
                store: std::cell::OnceCell::new(),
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
