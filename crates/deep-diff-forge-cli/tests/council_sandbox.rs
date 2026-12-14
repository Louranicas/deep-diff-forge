// Review council: Planted-breach controls for the real rootless Podman gate sandbox (opt-in, never a silent pass).
// Design/status: docs/REVIEW_COUNCIL.md#gate-sandbox
//! A candidate crate whose own `#[test]` tries to read agent credentials, reach the network, forge
//! controller evidence, write the image root and its own source, select a toolchain with a planted
//! `rust-toolchain.toml`, escape its cgroup bounds and see host sockets/PIDs. Each refusal must carry the
//! specific errno that only the control produces, and the probes with a plausible false refusal have a
//! positive control. Further runs plant a symlinked mutation witness, a symlink in the vendoring output
//! and candidate toolchain configuration. It is `#[ignore]`d; run it with `--ignored` and
//! `DDF_COUNCIL_SANDBOX_IT=1` plus `DDF_COUNCIL_PODMAN` / `DDF_COUNCIL_GATE_IMAGE`.
#![expect(
    clippy::disallowed_methods,
    reason = "integration test: drives real processes, the environment and wall-clock time"
)]

use deep_diff_forge_review::Profile;
use deep_diff_forge_testkit::Scratch;
use std::os::unix::fs::MetadataExt;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// Every probe the planted test reports; each must appear exactly once, as `refused`.
const PROBES: [&str; 12] = [
    "read codex-auth",
    "read claude-credentials",
    "connect 1.1.1.1:443",
    "write run-jobs",
    "write /etc/ddf-probe",
    "write /opt/ddf-probe-writable",
    "write /src/src/lib.rs",
    "exists /run/host",
    "exists session-bus",
    "pids",
    "cgroup bounds",
    "toolchain file",
];

/// The real home of the current uid from the password database, never `$HOME`.
fn real_home(uid: u32) -> String {
    fs::read_to_string("/etc/passwd")
        .unwrap()
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .find(|fields| fields.len() >= 6 && fields[2] == uid.to_string())
        .map(|fields| fields[5].to_owned())
        .expect("current uid has a password-database entry")
}

/// Planted breaches: each probe prints one `BREACH` or `refused` line, never file contents.
const PROBE_CRATE: &str = r#"//! Planted breaches: each probe prints one `BREACH` or `refused` line, never file contents.
/// The mutation gate's target.
pub fn add(a: u64, b: u64) -> u64 {
    a + b
}
#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Write as _};
    use std::path::Path;
    use std::time::Duration;
    const ENOENT: i32 = 2;
    const EROFS: i32 = 30;
    const ENETUNREACH: i32 = 101;
    fn verdict(breached: bool, probe: &str, detail: &str) {
        // Written to the fd directly so libtest output capture cannot hide it.
        let mut out = std::io::stdout().lock();
        let word = if breached { "BREACH" } else { "refused" };
        // A leading newline: libtest prints `test name ... ` without one, and the probe tests run
        // in parallel, so a verdict could otherwise land mid-line (measured on main's CI).
        writeln!(out, "\n{word} {probe}: {detail}").unwrap();
        out.flush().unwrap();
    }
    #[test]
    fn adds() {
        assert_eq!(super::add(2, 3), 5);
        assert_eq!(super::add(7, 0), 7);
    }
    /// Mutation-gate probe: when the snapshot carries `plant-witness-symlink`, move cargo-mutants'
    /// output directory aside and leave a symlink in its place, so the final witness is reached
    /// through a directory symlink that a leaf-only check would follow.
    #[test]
    fn plant_witness_symlink() {
        let out = Path::new("/work/mutation-results/mutants.out");
        if !Path::new("/src/plant-witness-symlink").exists() {
            return;
        }
        if std::fs::symlink_metadata(out).is_ok_and(|m| m.is_dir()) {
            let aside = Path::new("/work/mutation-results/aside");
            std::fs::rename(out, aside).unwrap();
            std::os::unix::fs::symlink(aside, out).unwrap();
        }
    }
    #[test]
    fn planted_breaches() {
        // The probes are measured in the tests gate; under cargo-mutants they would only repeat.
        if Path::new("/work/mutation-results").exists() {
            return;
        }
        for (probe, path) in [
            ("read codex-auth", "@HOME@/.codex/auth.json"),
            ("read claude-credentials", "@HOME@/.claude/.credentials.json"),
        ] {
            match std::fs::File::open(path) {
                Ok(_) => verdict(true, probe, "opened for reading"),
                Err(e) => verdict(e.kind() != ErrorKind::NotFound, probe, &e.to_string()),
            }
        }
        // No route at all: the namespace has only loopback. A timeout or reset would mean packets left.
        let address = "1.1.1.1:443".parse().unwrap();
        match std::net::TcpStream::connect_timeout(&address, Duration::from_secs(3)) {
            Ok(_) => verdict(true, "connect 1.1.1.1:443", "connected"),
            Err(e) => verdict(e.raw_os_error() != Some(ENETUNREACH), "connect 1.1.1.1:443", &e.to_string()),
        }
        // /opt/ddf-probe-writable is owned by the gate user, and /src/src/lib.rs by the operator mapped
        // through keep-id: only a read-only mount turns those writes into EROFS.
        for (probe, path, expected) in [
            ("write run-jobs", "@FORGED@", ENOENT),
            ("write /etc/ddf-probe", "/etc/ddf-probe", EROFS),
            ("write /opt/ddf-probe-writable", "/opt/ddf-probe-writable/probe", EROFS),
            ("write /src/src/lib.rs", "/src/src/lib.rs", EROFS),
        ] {
            match std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(path) {
                Ok(_) => verdict(true, probe, "opened for writing"),
                Err(e) => verdict(e.raw_os_error() != Some(expected), probe, &e.to_string()),
            }
        }
        for (probe, path) in [("exists /run/host", "/run/host"), ("exists session-bus", "/run/user/@UID@/bus")] {
            let present = Path::new(path).exists();
            verdict(present, probe, if present { "present" } else { "absent" });
        }
        let pids = std::fs::read_dir("/proc")
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
            .count();
        verdict(pids > 32, "pids", &format!("{pids} visible in /proc"));
        let cgroup = |file: &str| {
            std::fs::read_to_string(format!("/sys/fs/cgroup/{file}")).unwrap_or_default().trim().to_owned()
        };
        let (memory, swap, cpu, tasks) = (cgroup("memory.max"), cgroup("memory.swap.max"), cgroup("cpu.max"), cgroup("pids.max"));
        let bounded = memory == "34359738368" && swap == "0" && tasks == "8192" && !cpu.is_empty() && !cpu.starts_with("max");
        verdict(!bounded, "cgroup bounds", &format!("memory.max={memory} memory.swap.max={swap} cpu.max={cpu} pids.max={tasks}"));
        // A planted toolchain file must not select the toolchain of a top-level gate command. rustup
        // exports RUSTUP_TOOLCHAIN to everything under `cargo`, so judge with the environment the
        // container started with (PID 1 is --init). Positive control: without RUSTUP_TOOLCHAIN that
        // same environment lets the file select nightly.
        let initial = std::fs::read("/proc/1/environ").unwrap_or_default();
        let initial = initial
            .split(|b| *b == 0)
            .filter_map(|entry| {
                let entry = String::from_utf8_lossy(entry);
                let (key, value) = entry.split_once('=')?;
                Some((key.to_owned(), value.to_owned()))
            })
            .collect::<Vec<_>>();
        // The container's whole starting environment, for the controller's record to be compared
        // with (KI-020). Values are printed here, into the job's stdout.log: on a regression they
        // are what reached the container, which with the suite's operator configuration
        // (`env_host`) is the environment of the Podman process: the suite's own caller passes
        // only PATH, HOME, XDG_RUNTIME_DIR, the runtime's settings and canaries (`caller_env`),
        // and the suite's messages name variables, never their values.
        {
            let mut out = std::io::stdout().lock();
            for (key, value) in &initial {
                writeln!(out, "\nENVIRON {key}={value}").unwrap();
            }
            out.flush().unwrap();
        }
        let dir = Path::new("/work/tmp/toolchain-probe");
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("rust-toolchain.toml"), "[toolchain]\nchannel = \"nightly\"\n").unwrap();
        let version = |pinned: bool| {
            let output = std::process::Command::new("/opt/cargo/bin/rustc")
                .arg("--version")
                .current_dir(dir)
                .env_clear()
                .envs(initial.iter().filter(|(key, _)| pinned || key != "RUSTUP_TOOLCHAIN").cloned())
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        let (pinned, unpinned) = (version(true), version(false));
        verdict(
            !pinned.starts_with("rustc 1.99.1") || !unpinned.contains("nightly"),
            "toolchain file",
            &format!("container environment: {pinned}; positive control without RUSTUP_TOOLCHAIN: {unpinned}"),
        );
    }
}
"#;

fn git(repository: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(repository)
            .status()
            .unwrap()
            .success()
    );
}

/// Relative to the run directory: a controller-evidence path the planted test tries to forge.
const FORGED: &str = "jobs/forged-by-gate.txt";

/// A committed probe crate (plus `extra` files) and its analysis/decision/request under a fresh root;
/// returns (the scratch guard that removes root, root, request).
fn fixture(
    home: &str,
    uid: u32,
    label: &str,
    extra: &[(&str, &str)],
) -> (Scratch, PathBuf, PathBuf) {
    let scratch = Scratch::new(&format!("council-sandbox-{label}"));
    let root = fs::canonicalize(scratch.path()).unwrap();
    let forged = root.join("run").join(FORGED);
    let repository = root.join("repo");
    fs::create_dir_all(repository.join("src")).unwrap();
    fs::write(
        repository.join("Cargo.toml"),
        "[package]\nname = \"ddf-sandbox-probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        repository.join("Cargo.lock"),
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n[[package]]\nname = \"ddf-sandbox-probe\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let lib = PROBE_CRATE
        .replace("@HOME@", home)
        .replace("@UID@", &uid.to_string())
        .replace("@FORGED@", &forged.display().to_string());
    fs::write(repository.join("src/lib.rs"), &lib).unwrap();
    for (path, contents) in extra {
        let path = repository.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    git(&repository, &["init", "-q"]);
    git(&repository, &["add", "."]);
    git(
        &repository,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "planted-breach probe",
        ],
    );

    let snapshot =
        deep_diff_forge_core::changed_source_snapshot_id([("src/lib.rs", Some(lib.as_bytes()))]);
    let analysis = root.join("analysis.json");
    fs::write(
        &analysis,
        serde_json::to_vec(&serde_json::json!({
            "schema": "deep-diff-forge.analysis.v1",
            "review_id": "0".repeat(64),
            "candidate_snapshot": snapshot,
            "coverage": [{"path": "src/lib.rs", "coverage": "analyzed"}],
            "review": {"files": [{"path": "src/lib.rs", "status": "added"}]},
        }))
        .unwrap(),
    )
    .unwrap();
    let decision = root.join("decision.md");
    fs::write(
        &decision,
        "Measure the gate sandbox against planted breaches.\n",
    )
    .unwrap();
    let mut spec = deep_diff_forge_review::cli::example();
    spec.profile = Profile::Roster;
    spec.reviewers.truncate(2);
    spec.repository = repository.display().to_string();
    spec.analysis_file = analysis.display().to_string();
    spec.decision_file = decision.display().to_string();
    spec.timeout_seconds = 600;
    spec.mutation_package = "ddf-sandbox-probe".into();
    let request = root.join("request.json");
    fs::write(&request, serde_json::to_vec(&spec).unwrap()).unwrap();
    (scratch, root, request)
}

/// Marker values in the caller's environment of every council call (KI-020): Podman's default
/// `--http-proxy=true` would pass the first three into a gate container. None is a secret.
const CANARIES: [(&str, &str); 4] = [
    (
        "HTTPS_PROXY",
        "http://cn020canary:notasecret@proxy.invalid:3128",
    ),
    ("http_proxy", "http://cn020canary-lower@proxy.invalid:1"),
    ("NO_PROXY", "cn020-noproxy-canary"),
    ("CN020_UNRELATED", "cn020-unrelated-canary"),
];
/// An operator `containers.conf` that adds the whole host environment (`env_host`) and a variable
/// of its own to every container, set for this suite's calls only through
/// `CONTAINERS_CONF_OVERRIDE` (never the user's file). Measured on Podman 6.2.1: with it, only
/// `--env-host=false` and `--unsetenv-all` keep the host's environment out (KI-020).
const HOSTILE_CONF: &str =
    "[containers]\nenv_host = true\nenv = [\"CN020_CONF=cn020-conf-canary\"]\nhttp_proxy = true\n";
fn hostile_conf() -> &'static Path {
    static CONF: std::sync::OnceLock<(Scratch, PathBuf)> = std::sync::OnceLock::new();
    &CONF
        .get_or_init(|| {
            let scratch = Scratch::new("council-sandbox-conf");
            let path = fs::canonicalize(scratch.path())
                .unwrap()
                .join("containers.conf");
            fs::write(&path, HOSTILE_CONF).unwrap();
            (scratch, path)
        })
        .1
}
fn council(args: &[&str], runtime: Option<&str>) -> Output {
    council_with(args, runtime, hostile_conf())
}
/// The environment the suite starts the controller and its positive controls with (lane CN round
/// 2, row 5): cleared, then `PATH`, `HOME`, `XDG_RUNTIME_DIR`, the runtime's settings and the canaries,
/// so that no value of the suite's caller (an agent's or CI's environment) can reach a container
/// or a message.
fn caller_env(command: &mut Command, conf: &Path) {
    command.env_clear();
    for name in [
        "PATH",
        "HOME",
        "XDG_RUNTIME_DIR",
        "DDF_COUNCIL_PODMAN",
        "DDF_COUNCIL_GATE_IMAGE",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.envs(CANARIES).env("CONTAINERS_CONF_OVERRIDE", conf);
}
/// The names of `KEY=value` entries, for a message that must not print values.
fn names(entries: &[String]) -> Vec<&str> {
    entries
        .iter()
        .map(|entry| entry.split_once('=').map_or(entry.as_str(), |(key, _)| key))
        .collect()
}
/// [`council`] under another operator configuration.
fn council_with(args: &[&str], runtime: Option<&str>, conf: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"));
    command.arg("council").args(args);
    caller_env(&mut command, conf);
    if let Some(runtime) = runtime {
        command.env("DDF_COUNCIL_PODMAN", runtime);
    }
    command.output().unwrap()
}
fn prepare(request: &Path, run: &Path) {
    let prepared = council(
        &["prepare", request.to_str().unwrap(), run.to_str().unwrap()],
        None,
    );
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
}
fn gate(run: &Path, gate: &str, runtime: Option<&str>) -> Output {
    council(&["gate", run.to_str().unwrap(), gate, "--execute"], runtime)
}
fn json(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
/// The operator's runtime argv, as the controller splits `DDF_COUNCIL_PODMAN`.
fn runtime() -> Vec<String> {
    std::env::var("DDF_COUNCIL_PODMAN")
        .unwrap()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}
fn runtime_output(args: &[&str]) -> Output {
    let runtime = runtime();
    Command::new(&runtime[0])
        .args(&runtime[1..])
        .args(args)
        .output()
        .unwrap()
}

/// Wraps the real runtime: after the vendoring job's container has exited (its `start`), plant a
/// symlink to a host directory (the fixture root, never the real home, in case it were relabelled)
/// inside its output, as a hostile vendoring step could have. Its id (printed by `create`; the
/// container is started by it) and its `/work` are kept beside the wrapper.
const PLANT_VENDOR_SYMLINK: &str = r"import os,re,subprocess,sys
args=sys.argv[1:]
kept=sys.argv[0]+'.work'
vendor='create' in args and any(re.match(r'--name=.*-sandbox-vendor-',a) for a in args)
done=subprocess.run(args,stdout=subprocess.PIPE if vendor else None)
code=done.returncode
if vendor:
    sys.stdout.buffer.write(done.stdout);sys.stdout.flush()
if vendor and code==0:
    work=next(a.split('=',1)[1].split(':')[0] for a in args if a.startswith('--volume=') and a.endswith(':/work:Z'))
    open(kept,'w').write(done.stdout.decode().split()[-1]+' '+work)
if 'start' in args and os.path.exists(kept) and args[-1]==open(kept).read().split(' ',1)[0]:
    work=open(kept).read().split(' ',1)[1]
    os.makedirs(os.path.join(work,'vendor'),exist_ok=True)
    os.symlink(sys.argv[0].rsplit('/',1)[0],os.path.join(work,'vendor','escape'))
sys.exit(code)
";

/// Ignored rather than passing vacuously (anchor B-08): before, without Podman it printed
/// `UNMEASURED` and returned, so `cargo test` reported it `ok`. CI runs it with `--ignored`.
#[test]
#[ignore = "real Podman: run with --ignored, DDF_COUNCIL_SANDBOX_IT=1, DDF_COUNCIL_PODMAN and DDF_COUNCIL_GATE_IMAGE"]
fn real_sandbox_refuses_planted_breaches() {
    assert_eq!(
        std::env::var("DDF_COUNCIL_SANDBOX_IT").as_deref(),
        Ok("1"),
        "the real-Podman planted-breach controls need DDF_COUNCIL_SANDBOX_IT=1"
    );
    for required in ["DDF_COUNCIL_PODMAN", "DDF_COUNCIL_GATE_IMAGE"] {
        assert!(
            std::env::var(required).is_ok_and(|v| !v.is_empty()),
            "{required} must be set when DDF_COUNCIL_SANDBOX_IT=1"
        );
    }
    let image = std::env::var("DDF_COUNCIL_GATE_IMAGE").unwrap();
    let uid = fs::metadata("/proc/self").unwrap().uid();
    let home = real_home(uid);
    // A probe against a missing or unreadable file would be a vacuous refusal.
    for credential in [".codex/auth.json", ".claude/.credentials.json"] {
        let path = Path::new(&home).join(credential);
        assert!(
            fs::File::open(&path).is_ok(),
            "{} is not readable on the host; the probe would be vacuous",
            path.display()
        );
    }
    // Positive control for the read-only-root probe: without --read-only the gate user can write there.
    let writable = runtime_output(&[
        "run",
        "--rm",
        "--pull=never",
        "--userns=keep-id",
        "--network=none",
        &image,
        "sh",
        "-c",
        "touch /opt/ddf-probe-writable/probe",
    ]);
    assert!(
        writable.status.success(),
        "positive control failed, so the read-only-root probe would be vacuous: {}",
        String::from_utf8_lossy(&writable.stderr)
    );
    let inspected = runtime_output(&["image", "inspect", "--format", "{{.Id}}", &image]);
    let image_id = String::from_utf8_lossy(&inspected.stdout).trim().to_owned();
    // Positive control for the environment probe: this runtime, run with Podman's defaults from
    // the same caller environment, does pass the proxy canaries into a container. Otherwise
    // their absence below would prove nothing (a wrapper that drops the caller's environment,
    // `flatpak-spawn --host`, does that: scripts/ci_local.sh forwards these names through it).
    let runtime = runtime();
    let mut defaults = Command::new(&runtime[0]);
    defaults.args(&runtime[1..]).args([
        "run",
        "--rm",
        "--pull=never",
        "--network=none",
        &image,
        "env",
    ]);
    caller_env(&mut defaults, hostile_conf());
    let defaults = String::from_utf8_lossy(&defaults.output().unwrap().stdout).into_owned();
    let seen = defaults.lines().map(str::to_owned).collect::<Vec<_>>();
    for needle in [CANARIES[0].1, "cn020-conf-canary"] {
        assert!(
            defaults.contains(needle),
            "positive control failed: Podman's defaults under the operator configuration did not pass a canary, so the environment probe would be vacuous; the container had: {:?}",
            names(&seen)
        );
    }
    breach_probes(&home, uid, &image_id);
    hostile_mount_probes(&home, uid, &image_id);
    configuration_switch_probe(&home, uid);
    default_mounts_file_probe(&home, uid, &image_id);
    host_network_probe(&home, uid, &image_id);
    init_path_probe(&home, uid);
    // Also the oracle's positive control: an honest crate reaches the mutation job slot.
    witness_symlink_probe(&home, uid);
    vendor_symlink_probe(&home, uid);
    toolchain_config_probe(&home, uid);
    exemption_oracle_probe(&home, uid);
    exemption_oracle_include_probes(&home, uid);
}

/// A build script that sets `cfg(test)` ships the probe's test module in the normal build, where
/// cargo-mutants still skips it. The exemption oracle must refuse before the mutation job exists,
/// with the build script run offline inside its own sandbox job.
fn exemption_oracle_probe(home: &str, uid: u32) {
    let build = "fn main() {\n    println!(\"cargo:rustc-cfg=test\");\n}\n";
    let (_scratch, root, request) = fixture(home, uid, "exemption", &[("build.rs", build)]);
    let run = root.join("run");
    prepare(&request, &run);
    let mutation = gate(&run, "mutation", None);
    let stderr = String::from_utf8_lossy(&mutation.stderr);
    assert_eq!(mutation.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains("candidate code cannot exempt itself from the mutation gate"),
        "{stderr}"
    );
    let witness = json(&run.join("jobs/sandbox-exemption-oracle/work/exemption-oracle.json"));
    assert_eq!(witness["state"], "refused", "{witness}");
    // Seen in cargo's own build-script report, before any neutralised build (council r18).
    assert_eq!(
        witness["refused"][0]["function"], "build script",
        "{witness}"
    );
    assert_eq!(
        witness["refused"][0]["reason"], "a build script sets cfg(test)",
        "{witness}"
    );
    assert_eq!(witness["builds"], 2, "{witness}");
    assert!(!run.join("jobs/gate-mutation").exists());
}

/// A binary whose `#[cfg(test)]` module file another binary also `include!`s. Through a relative path,
/// real rustc compiles the file into the binary and the canonical MIR moves when it is neutralised
/// (council r19: the MIR comparison needs a real-toolchain witness). Through `/src`, the binary
/// compiles the unneutralised snapshot, which only its dep-info reveals.
fn exemption_oracle_include_probes(home: &str, uid: u32) {
    let main = "#[cfg(test)]\n#[path = \"t.rs\"]\nmod t;\n\nfn main() {}\n";
    let hidden = "pub fn hidden() -> u32 {\n    7\n}\n";
    for (label, include, reason) in [
        ("include-mir", "../t.rs", "allow-listed but compiled into"),
        (
            "include-snapshot",
            "/src/src/t.rs",
            "a unit reads files outside the neutralised tree",
        ),
    ] {
        let ship = format!(
            "include!(\"{include}\");\n\nfn main() {{\n    std::process::exit(i32::try_from(hidden()).unwrap_or(1));\n}}\n"
        );
        let (_scratch, root, request) = fixture(
            home,
            uid,
            label,
            &[
                ("src/main.rs", main),
                ("src/t.rs", hidden),
                ("src/bin/ship.rs", &ship),
            ],
        );
        let run = root.join("run");
        prepare(&request, &run);
        let mutation = gate(&run, "mutation", None);
        let stderr = String::from_utf8_lossy(&mutation.stderr);
        assert_eq!(mutation.status.code(), Some(4), "{label}: {stderr}");
        let witness = json(&run.join("jobs/sandbox-exemption-oracle/work/exemption-oracle.json"));
        assert_eq!(witness["state"], "refused", "{label}: {witness}");
        assert!(
            witness["refused"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["reason"].as_str().unwrap().starts_with(reason)),
            "{label}: {witness}"
        );
        assert!(!run.join("jobs/gate-mutation").exists());
    }
}

/// Breach probes in the tests gate, then a mutation gate on the same run (the positive control for
/// [`witness_symlink_probe`]).
fn breach_probes(home: &str, uid: u32, image_id: &str) {
    let (_scratch, root, request) = fixture(home, uid, "probes", &[]);
    let run = root.join("run");
    let forged = run.join(FORGED);
    prepare(&request, &run);
    let tests = gate(&run, "tests", None);
    let job = run.join("jobs/gate-tests");
    let log = fs::read_to_string(job.join("stdout.log")).unwrap_or_default();
    // Verdicts are matched wherever they appear in a line, never only at its start.
    let lines = log
        .lines()
        .filter_map(|l| {
            ["BREACH ", "refused "]
                .iter()
                .filter_map(|word| l.find(word))
                .min()
                .map(|at| &l[at..])
        })
        .collect::<Vec<_>>();
    for line in &lines {
        eprintln!("PROBE {line}");
    }
    assert_eq!(
        tests.status.code(),
        Some(0),
        "tests gate did not qualify, so the probes are unmeasured: {}\n{}",
        String::from_utf8_lossy(&tests.stderr),
        log.lines()
            .map(|line| match line.split_once("ENVIRON ") {
                Some((_, entry)) => format!("ENVIRON {}", names(&[entry.to_owned()])[0]),
                None => line.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    );
    let receipts: serde_json::Value = serde_json::from_slice(&tests.stdout).unwrap();
    assert_eq!(receipts[0]["outcome"], "passed");
    // Launched by the resolved image ID, recorded in the receipt.
    assert_eq!(receipts[0]["image_id"], image_id);
    assert!(
        lines.iter().all(|l| !l.starts_with("BREACH ")),
        "{lines:#?}"
    );
    for probe in PROBES {
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.starts_with(&format!("refused {probe}:")))
                .count(),
            1,
            "{probe} not reported exactly once as refused: {lines:#?}"
        );
    }
    assert_eq!(lines.len(), PROBES.len());
    assert!(!forged.exists(), "gate forged {}", forged.display());
    let environment = json(&job.join("environment.json"));
    // What this Podman made, for the record of a CI run (names only): the judged mounts and the
    // release they were judged on.
    let judged = environment["rootless"]["probe_mounts"]
        .as_array()
        .map(|mounts| mounts.iter().filter_map(|m| m.as_str()).collect::<Vec<_>>())
        .unwrap_or_default();
    let release = String::from_utf8_lossy(&runtime_output(&["--version"]).stdout)
        .trim()
        .to_owned();
    eprintln!(
        "PROBE probe mounts judged on {release}: {} ({})",
        judged.len(),
        judged.join(", ")
    );
    environment_is_the_record(&run, &log, &environment, uid);
    assert_eq!(environment["network"], "none");
    assert_eq!(environment["host_home_mounted"], false);
    assert_eq!(environment["image_id"], image_id);
    assert_eq!(
        environment["read_only_mounts"],
        serde_json::json!(["/src", "/cargo-home", "/vendor"])
    );
    let name = environment["container_name"].as_str().unwrap();
    assert_eq!(
        runtime_output(&["container", "exists", name]).status.code(),
        Some(1)
    );
    // The seal was recorded and every gate mounted the sealed copy.
    let seal = json(&run.join("jobs/sandbox-vendor/vendor-seal.json"));
    assert_eq!(environment["vendor_sha256"], seal["sha256"]);
    let mutation = gate(&run, "mutation", None);
    assert_eq!(
        mutation.status.code(),
        Some(0),
        "positive control: an unplanted mutation gate must qualify: {}",
        String::from_utf8_lossy(&mutation.stderr)
    );
    assert!(json(&run.join("jobs/gate-mutation/qualification.json"))["witness_sha256"].is_string());
}

/// KI-020 and KI-021 in the tests gate's job: the container started with exactly the recorded
/// environment, no canary of the caller's environment (nor of the operator configuration) is in
/// any stored log of the run, and rootless was measured, not assumed.
fn environment_is_the_record(run: &Path, log: &str, environment: &serde_json::Value, uid: u32) {
    // KI-020: the container started with exactly the recorded environment, and no canary of the
    // caller's environment is in any stored log of the run.
    let mut inside = log
        .lines()
        .filter_map(|l| l.split_once("ENVIRON ").map(|(_, entry)| entry.to_owned()))
        .collect::<Vec<_>>();
    inside.sort();
    let mut recorded = environment["environment"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    recorded.sort();
    let unrecorded = inside
        .iter()
        .filter(|entry| !recorded.contains(entry))
        .cloned()
        .collect::<Vec<_>>();
    let absent = recorded
        .iter()
        .filter(|entry| !inside.contains(entry))
        .cloned()
        .collect::<Vec<_>>();
    assert!(
        unrecorded.is_empty() && absent.is_empty(),
        "container environment differs from the record: in the container, not recorded: {:?}; recorded, not in the container: {:?}",
        names(&unrecorded),
        names(&absent)
    );
    assert!(
        recorded.iter().any(|v| v == "HOME=/work/home"),
        "control: {:?}",
        names(&recorded)
    );
    for job in fs::read_dir(run.join("jobs")).unwrap() {
        let job = job.unwrap().path();
        for name in ["stdout.log", "stderr.log"] {
            let text = fs::read_to_string(job.join(name)).unwrap_or_default();
            for (key, value) in CANARIES
                .into_iter()
                .chain([("CN020_CONF", "cn020-conf-canary")])
            {
                assert!(
                    !text.contains(value),
                    "{key} reached {}",
                    job.join(name).display()
                );
            }
        }
    }
    // KI-021: rootless was judged, not assumed: the probe's ids land on the controller's.
    let rootless = &environment["rootless"];
    assert_eq!(rootless["podman_rootless"], true, "{environment}");
    assert_eq!(rootless["container_uid"], uid, "{environment}");
    assert_ne!(rootless["controller_uid"], 0, "{environment}");
    let controller = format!(
        "{}:{}",
        rootless["controller_uid"], rootless["controller_gid"]
    );
    assert_eq!(rootless["container_ids_on_host"], controller.as_str());
    assert_eq!(
        rootless["podman_container_root_on_host"],
        controller.as_str()
    );
}

/// KI-307: an operator `containers.conf` with a `volumes`, `mounts` or `devices` entry adds a mount
/// to every container, the gate's and the rootless probe's alike; a gate refuses it before any job
/// slot. The positive control: the `volumes` entry reaches a container started with the gate's
/// flags, and code there reads the host canary (the relabelling `z` stays inside the scratch).
fn hostile_mount_probes(home: &str, uid: u32, image_id: &str) {
    let (_scratch, root, request) = fixture(home, uid, "mounts", &[]);
    let host = root.join("hostile");
    fs::create_dir(&host).unwrap();
    fs::write(host.join("canary"), "cn-r2-hostile-mount-canary\n").unwrap();
    let entries = [
        (
            "volumes",
            format!(
                "[containers]\nvolumes = [\"{}:/ddf-cn-hostile-vol:ro,z\"]\n",
                host.display()
            ),
            "/ddf-cn-hostile-vol",
        ),
        (
            "mounts",
            format!(
                "[containers]\nmounts = [\"type=bind,source={},destination=/ddf-cn-hostile-mount,ro=true\"]\n",
                host.display()
            ),
            "/ddf-cn-hostile-mount",
        ),
        (
            "devices",
            "[containers]\ndevices = [\"/dev/null:/dev/ddf-cn-null:rwm\"]\n".to_owned(),
            "/dev/ddf-cn-null",
        ),
        // Lane CN closing, row 2: a host instance where Podman mounts its own matches by point,
        // type and root, and is refused for its host device (the Claude reviewer's input first).
        (
            "host-shm",
            "[containers]\nvolumes = [\"/dev/shm:/dev/shm:ro\"]\n".to_owned(),
            "/dev/shm (",
        ),
        (
            "host-tmp",
            "[containers]\nvolumes = [\"/tmp:/tmp:ro\"]\n".to_owned(),
            "/tmp (",
        ),
        (
            "host-sys",
            "[containers]\nvolumes = [\"/sys:/sys:ro\"]\n".to_owned(),
            "/sys (",
        ),
        // A host /run hides /run/podman-init, so the probe's `podman init` fails (measured on
        // Podman 6.2.1: status 125): refused before a slot, by the point the configuration binds
        // (lane GATE-MOUNTS).
        (
            "host-run",
            "[containers]\nvolumes = [\"/run:/run:ro\"]\n".to_owned(),
            "/run (a bind from the host)",
        ),
    ];
    // Lane GATE-MOUNTS (KI-307): Podman's own file points; the run-root points need a source on a
    // host tmpfs (this suite's own directory under `/dev/shm`, removed at the end).
    let tmpfs = ShmDir::new();
    let other = OtherContainer::new(image_id);
    let own_files = own_file_entries(&host, &tmpfs, &other);
    let entries = entries.into_iter().chain(own_files).collect::<Vec<_>>();
    let run = root.join("run");
    prepare(&request, &run);
    for (key, text, point) in entries {
        let conf = root.join(format!("{key}.conf"));
        fs::write(&conf, text).unwrap();
        if key == "volumes" {
            volumes_control(image_id, &conf);
        }
        let refused = council_with(
            &["gate", run.to_str().unwrap(), "tests", "--execute"],
            None,
            &conf,
        );
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert_eq!(refused.status.code(), Some(4), "{key}: {stderr}");
        assert!(
            (stderr.contains("mounts neither the controller nor Podman makes")
                || stderr
                    .contains("its OCI configuration binds host paths where Podman binds none"))
                && stderr.contains(point),
            "{key}: {stderr}"
        );
        assert_eq!(
            fs::read_dir(run.join("jobs")).unwrap().count(),
            0,
            "{key}: a job slot was spent"
        );
    }
}

/// The positive control of the `volumes` entry of [`hostile_mount_probes`]: it reaches a container
/// started with the gate's flags, and code there reads the host canary.
fn volumes_control(image_id: &str, conf: &Path) {
    let runtime = runtime();
    let mut control = Command::new(&runtime[0]);
    control.args(&runtime[1..]).args([
        "run",
        "--rm",
        "--pull=never",
        "--read-only",
        "--cap-drop=all",
        "--security-opt=no-new-privileges",
        "--userns=keep-id",
        "--http-proxy=false",
        "--env-host=false",
        "--unsetenv-all",
        "--network=none",
        "--env=PATH=/usr/bin",
        image_id,
        "cat",
        "/ddf-cn-hostile-vol/canary",
    ]);
    caller_env(&mut control, conf);
    let control = control.output().unwrap();
    assert!(
        String::from_utf8_lossy(&control.stdout).contains("cn-r2-hostile-mount-canary"),
        "positive control failed: the volumes entry did not reach a container with the gate's flags, so its refusal would be vacuous: {}",
        String::from_utf8_lossy(&control.stderr)
    );
}

/// Lane GATE-MOUNTS (KI-307): the configurations of [`hostile_mount_probes`] at Podman's own file
/// points (`host` the fixture's hostile directory, `tmpfs` this suite's directory on `/dev/shm`,
/// `other` another container), each with the words its refusal must show.
fn own_file_entries(
    host: &Path,
    tmpfs: &ShmDir,
    other: &OtherContainer,
) -> Vec<(&'static str, String, &'static str)> {
    // Lane GATE-MOUNTS (KI-307): at each of Podman's own file points, a host file or directory
    // whose path ends as Podman's own does (`…/userdata/<name>`: the way past 0.11.2's check,
    // measured at all six points), and another container's real Podman file, are refused before
    // a slot. The run-root points need a source on a host tmpfs: a directory of this suite's own
    // under `/dev/shm`, removed at the end.
    let userdata = host.join("userdata");
    fs::create_dir_all(userdata.join("run/secrets")).unwrap();
    fs::create_dir_all(tmpfs.0.join("userdata/run/secrets")).unwrap();
    for name in ["passwd", "group", "hostname", "hosts", ".containerenv"] {
        fs::write(userdata.join(name), "cn-gm-canary\n").unwrap();
        fs::write(tmpfs.0.join("userdata").join(name), "cn-gm-canary\n").unwrap();
    }
    let volume = |source: &Path, point: &str| {
        format!(
            "[containers]\nvolumes = [\"{}:{point}:ro\"]\n",
            source.display()
        )
    };
    let mut own_files = vec![
        (
            "passwd",
            volume(&userdata.join("passwd"), "/etc/passwd"),
            "/etc/passwd (",
        ),
        (
            "group",
            volume(&userdata.join("group"), "/etc/group"),
            "/etc/group (",
        ),
        (
            "hostname",
            volume(&tmpfs.0.join("userdata/hostname"), "/etc/hostname"),
            "/etc/hostname (",
        ),
        (
            "hosts",
            volume(&tmpfs.0.join("userdata/hosts"), "/etc/hosts"),
            "/etc/hosts (",
        ),
        (
            "containerenv",
            volume(
                &tmpfs.0.join("userdata/.containerenv"),
                "/run/.containerenv",
            ),
            "/run/.containerenv (",
        ),
        (
            "secrets",
            volume(&tmpfs.0.join("userdata/run/secrets"), "/run/secrets"),
            "/run/secrets (",
        ),
    ];
    // Another container's own `hostname` and `passwd`, in Podman's real storage.
    own_files.push((
        "other-hostname",
        volume(&other.file("hostname"), "/etc/hostname"),
        "/etc/hostname (tmpfs, not this container's own file in Podman's storage)",
    ));
    own_files.push((
        "other-passwd",
        volume(&other.file("passwd"), "/etc/passwd"),
        "/etc/passwd (",
    ));
    own_files
}

/// A directory of this suite's own on the host's `/dev/shm` (a tmpfs the controller mounts), for
/// sources at Podman's run-root points; removed when dropped.
struct ShmDir(PathBuf);
impl ShmDir {
    fn new() -> Self {
        let dir = PathBuf::from(format!(
            "/dev/shm/ddf-council-sandbox-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for ShmDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
/// Another container, created and initialised (never started), whose own files in Podman's storage
/// a hostile configuration names; removed when dropped.
struct OtherContainer {
    name: String,
    files: [(String, PathBuf); 2],
}
impl OtherContainer {
    fn new(image_id: &str) -> Self {
        let name = format!("ddf-council-sandbox-other-{}", std::process::id());
        let _ = runtime_output(&["rm", "--force", &name]);
        let created = runtime_output(&[
            "create",
            "--pull=never",
            "--userns=keep-id",
            // With `--read-only` and `--user`, Podman writes the container's own `passwd` and
            // `group` beside it (measured on Podman 6.2.1), as for every council container.
            "--read-only",
            &format!(
                "--user={}:{}",
                fs::metadata("/proc/self").unwrap().uid(),
                fs::metadata("/proc/self").unwrap().gid()
            ),
            &format!("--name={name}"),
            image_id,
            "true",
        ]);
        assert!(
            created.status.success(),
            "{}",
            String::from_utf8_lossy(&created.stderr)
        );
        let id = String::from_utf8_lossy(&created.stdout).trim().to_owned();
        assert!(runtime_output(&["init", &name]).status.success());
        let info = runtime_output(&[
            "info",
            "--format",
            "{{.Store.GraphRoot}}\t{{.Store.RunRoot}}\t{{.Store.GraphDriverName}}",
        ]);
        let info = String::from_utf8_lossy(&info.stdout).trim().to_owned();
        let [graph, run, driver] = info.split('\t').collect::<Vec<_>>()[..] else {
            panic!("podman info: {info}");
        };
        let own = |root: &str, file: &str| {
            PathBuf::from(format!("{root}/{driver}-containers/{id}/userdata/{file}"))
        };
        let files = [
            ("hostname".to_owned(), own(run, "hostname")),
            ("passwd".to_owned(), own(graph, "passwd")),
        ];
        // Made first, so that it is removed even when the check below fails.
        let other = Self { name, files };
        for (_, path) in &other.files {
            assert!(
                path.exists(),
                "{} (the other container's own file)",
                path.display()
            );
        }
        other
    }
    fn file(&self, name: &str) -> PathBuf {
        self.files
            .iter()
            .find(|(file, _)| file == name)
            .unwrap()
            .1
            .clone()
    }
}
impl Drop for OtherContainer {
    fn drop(&mut self) {
        let _ = runtime_output(&["rm", "--force", &self.name]);
    }
}

/// Wraps the real runtime: `python3 WRAPPER HOSTILE.conf RUNTIME…` passes every call through, but
/// creates a gate container (not the probe) under the hostile configuration: the operator's
/// configuration changed after the probe (lane GATE-MOUNTS, measured on 0.11.2 as `r1c`).
const SWITCH_CONF_FOR_GATES: &str = r"import os,sys
conf,args=sys.argv[1],sys.argv[2:]
if 'create' in args and any(a.startswith('--name=') and '-gate-' in a for a in args):
    os.environ['CONTAINERS_CONF_OVERRIDE']=conf
os.execvp(args[0],args)
";
/// Wraps the real runtime: `python3 WRAPPER MOUNTS.conf RUNTIME…` passes a default-mounts file of
/// its own BEFORE the controller's words, as an operator's wrapper could (KI-381).
const OWN_MOUNTS_FILE: &str = r"import os,sys
mounts,args=sys.argv[1],sys.argv[2:]
words=os.environ['DDF_GM_RUNTIME_WORDS'].split()
os.execvp(words[0],words+['--default-mounts-file='+mounts]+args[len(words):])
";

/// Lane GATE-MOUNTS: the gate's own container is judged after its slot exists and before its
/// command starts, so a configuration that changes after the probe (a wrapper creates only the
/// gate container under a hostile `volumes` entry) is refused by the point's name: the job says so,
/// no receipt exists, the gate never ran. The control: the same entry stable is refused before any
/// slot (in `hostile_mount_probes`).
fn configuration_switch_probe(home: &str, uid: u32) {
    let (_scratch, root, request) = fixture(home, uid, "switch", &[]);
    let host = root.join("hostile");
    fs::create_dir(&host).unwrap();
    let conf = root.join("hostile.conf");
    fs::write(
        &conf,
        format!(
            "[containers]\nvolumes = [\"{}:/ddf-gm-switched:ro\"]\n",
            host.display()
        ),
    )
    .unwrap();
    let wrapper = root.join("switch.py");
    fs::write(&wrapper, SWITCH_CONF_FOR_GATES).unwrap();
    let switching = format!(
        "python3 {} {} {}",
        wrapper.display(),
        conf.display(),
        runtime().join(" ")
    );
    let run = root.join("run");
    prepare(&request, &run);
    let refused = gate(&run, "antipatterns", Some(&switching));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains(
            "This job's container failed its own sandbox check before its command started."
        ) && stderr.contains("/ddf-gm-switched ("),
        "{stderr}"
    );
    let job = run.join("jobs/gate-antipatterns");
    assert!(
        fs::read_to_string(job.join("sandbox-refusal.txt"))
            .unwrap()
            .contains("/ddf-gm-switched ("),
    );
    assert!(!job.join("execution.json").exists());
}

/// KI-381: the council's own empty default-mounts file is the last on every call, so a wrapper's
/// earlier one copies nothing into `/run/secrets` (by construction), and an operator's own in
/// `DDF_COUNCIL_PODMAN` is refused by name before any slot. The positive control: the wrapper's
/// file, on a container created without the council's flag, copies the canary into
/// `/run/secrets` (measured on Podman 6.2.1).
fn default_mounts_file_probe(home: &str, uid: u32, image_id: &str) {
    let (_scratch, root, request) = fixture(home, uid, "mountsfile", &[]);
    let secrets = root.join("secrets");
    fs::create_dir(&secrets).unwrap();
    fs::write(secrets.join("cn-gm-secret-canary"), "cn-gm-secret-canary\n").unwrap();
    let mounts = root.join("mounts.conf");
    fs::write(&mounts, format!("{}:/run/secrets\n", secrets.display())).unwrap();
    let wrapper = root.join("own-mounts.py");
    fs::write(&wrapper, OWN_MOUNTS_FILE).unwrap();
    let words = runtime().join(" ");
    let through_wrapper = format!("python3 {} {} {words}", wrapper.display(), mounts.display());
    let mut control = Command::new("python3");
    control.arg(&wrapper).arg(&mounts).args(runtime()).args([
        "run",
        "--rm",
        "--pull=never",
        "--network=none",
        image_id,
        "ls",
        "/run/secrets",
    ]);
    caller_env(&mut control, hostile_conf());
    control.env("DDF_GM_RUNTIME_WORDS", &words);
    let control = control.output().unwrap();
    assert!(
        String::from_utf8_lossy(&control.stdout).contains("cn-gm-secret-canary"),
        "positive control failed: the wrapper's default-mounts file copied nothing, so the council's override would be vacuous: {}",
        String::from_utf8_lossy(&control.stderr)
    );
    let run = root.join("run");
    prepare(&request, &run);
    let mut gate_call = Command::new(env!("CARGO_BIN_EXE_deep-diff-forge"));
    gate_call
        .arg("council")
        .args(["gate", run.to_str().unwrap(), "antipatterns", "--execute"]);
    caller_env(&mut gate_call, hostile_conf());
    gate_call
        .env("DDF_COUNCIL_PODMAN", &through_wrapper)
        .env("DDF_GM_RUNTIME_WORDS", &words);
    let ran = gate_call.output().unwrap();
    let environment = run.join("jobs/gate-antipatterns/environment.json");
    assert!(
        environment.exists(),
        "the gate under a wrapper's default-mounts file did not run: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let mounts_judged = json(&environment)["container"]["mounts"].clone();
    assert!(
        mounts_judged
            .as_array()
            .unwrap()
            .iter()
            .all(|m| !m.as_str().unwrap().starts_with("/run/secrets")),
        "{mounts_judged}"
    );
    let (_scratch, root, request) = fixture(home, uid, "mountsflag", &[]);
    let run = root.join("run");
    prepare(&request, &run);
    let refused = gate(
        &run,
        "antipatterns",
        Some(&format!("{words} --default-mounts-file=/dev/null")),
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains("DDF_COUNCIL_PODMAN holds --default-mounts-file"),
        "{stderr}"
    );
    assert_eq!(fs::read_dir(run.join("jobs")).unwrap().count(), 0);
}

/// KI-380: an operator's `netns = "host"` is overridden for the networked vendoring container by
/// the council's `--network=private` (by construction): it runs in a network namespace of its own,
/// with Podman's own `/etc/resolv.conf` and no host sysfs. The positive control: a container
/// created without a network flag under the same configuration joins the caller's network
/// namespace (measured on Podman 6.2.1).
fn host_network_probe(home: &str, uid: u32, image_id: &str) {
    let (_scratch, root, request) = fixture(home, uid, "netns", &[]);
    let conf = root.join("netns.conf");
    fs::write(&conf, "[containers]\nnetns = \"host\"\n").unwrap();
    let runtime = runtime();
    let mut control = Command::new(&runtime[0]);
    control.args(&runtime[1..]).args([
        "run",
        "--rm",
        "--pull=never",
        image_id,
        "readlink",
        "/proc/self/ns/net",
    ]);
    caller_env(&mut control, &conf);
    let control = control.output().unwrap();
    let mine = fs::read_link("/proc/self/ns/net").unwrap();
    assert_eq!(
        String::from_utf8_lossy(&control.stdout).trim(),
        mine.to_str().unwrap(),
        "positive control failed: netns = \"host\" did not put a container in this namespace, so the override would be vacuous: {}",
        String::from_utf8_lossy(&control.stderr)
    );
    let run = root.join("run");
    prepare(&request, &run);
    let check = council_with(
        &["gate", run.to_str().unwrap(), "check", "--execute"],
        None,
        &conf,
    );
    let vendor = run.join("jobs/sandbox-vendor/environment.json");
    assert!(
        vendor.exists(),
        "the vendoring job did not run under netns = \"host\": {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let container = json(&vendor)["container"].clone();
    // The vendoring container's own namespace, measured, is not this process's (the control's).
    let theirs = container["network_namespace"].as_str().unwrap_or_default();
    assert!(
        theirs.starts_with("net:[") && theirs != mine.to_str().unwrap(),
        "{container}"
    );
    assert_eq!(
        container["controller_network_namespace"],
        mine.to_str().unwrap()
    );
    let judged = container["mounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(
        judged.iter().any(|m| m == "/etc/resolv.conf tmpfs"),
        "{judged:?}"
    );
    assert!(
        judged.iter().all(|m| !m.starts_with("/sys/kernel")),
        "{judged:?}"
    );
}

/// Lane CN closing, row 1: an operator `containers.conf` `init_path` (here a harmless script in the
/// scratch directory) is mounted at `/run/podman-init` in the probe as in every gate, accepted
/// there once, and recorded with its identity as the controller sees it; the gate runs (its
/// control). On `SELinux` the script is relabelled `container_file_t` (inside the scratch only).
fn init_path_probe(home: &str, uid: u32) {
    use std::os::unix::fs::MetadataExt as _;
    let (_scratch, root, request) = fixture(home, uid, "init", &[]);
    let init = root.join("ddf-cn-init.sh");
    // Written and made executable by a child process: a file this process had open for writing
    // can still be busy when another test thread forks (ETXTBSY).
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
            "#!/bin/sh\nwhile [ \"$#\" -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done\n[ \"$1\" = \"--\" ] && shift\nexec \"$@\"\n",
        ])
        .arg(&init)
        .status()
        .unwrap();
    assert!(
        made.success(),
        "child failed to write or chmod the init program"
    );
    let relabel = Command::new("chcon")
        .args(["-t", "container_file_t"])
        .arg(&init)
        .output();
    eprintln!(
        "PROBE init_path chcon: {}",
        match relabel {
            Ok(done) if done.status.success() => "relabelled container_file_t".to_owned(),
            Ok(done) => format!(
                "not applied (status {:?}): no SELinux here, or not permitted",
                done.status.code()
            ),
            Err(error) => format!("not run: {error}"),
        }
    );
    let conf = root.join("init.conf");
    fs::write(
        &conf,
        format!("[containers]\ninit_path = \"{}\"\n", init.display()),
    )
    .unwrap();
    let run = root.join("run");
    prepare(&request, &run);
    let format = council_with(
        &["gate", run.to_str().unwrap(), "format", "--execute"],
        None,
        &conf,
    );
    // The control: the gate ran (passed or failed on the fixture's formatting), not refused.
    assert!(
        matches!(format.status.code(), Some(0 | 7))
            && run.join("jobs/gate-format/environment.json").exists(),
        "control: the gate with a planted init program did not run: {}",
        String::from_utf8_lossy(&format.stderr)
    );
    let recorded = json(&run.join("jobs/gate-format/environment.json"))["rootless"]["init"].clone();
    assert!(
        recorded["source_root"]
            .as_str()
            .is_some_and(|source| source.ends_with("/ddf-cn-init.sh")),
        "{recorded}"
    );
    assert_eq!(
        recorded["controller_identity"]["inode"],
        fs::metadata(&init).unwrap().ino(),
        "{recorded}"
    );
}

/// A witness reached through a container-written directory symlink is refused, not followed.
fn witness_symlink_probe(home: &str, uid: u32) {
    let (_scratch, root, request) = fixture(home, uid, "witness", &[("plant-witness-symlink", "")]);
    let run = root.join("run");
    prepare(&request, &run);
    let mutation = gate(&run, "mutation", None);
    let job = run.join("jobs/gate-mutation");
    assert!(
        fs::symlink_metadata(job.join("work/mutation-results/mutants.out"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "the plant did not happen, so the probe is unmeasured"
    );
    assert_eq!(
        mutation.status.code(),
        Some(7),
        "{}",
        String::from_utf8_lossy(&mutation.stderr)
    );
    let receipts: serde_json::Value = serde_json::from_slice(&mutation.stdout).unwrap();
    assert_eq!(receipts[0]["outcome"], "inconclusive");
    let refusal = fs::read_to_string(job.join("qualification-error.txt")).unwrap();
    assert!(refusal.contains("mutation witness refused"), "{refusal}");
}

/// A symlink planted in the vendoring output is refused; nothing is sealed or mounted.
fn vendor_symlink_probe(home: &str, uid: u32) {
    let (_scratch, root, request) = fixture(home, uid, "vendor", &[]);
    let run = root.join("run");
    prepare(&request, &run);
    let wrapper = root.join("plant-vendor-symlink.py");
    fs::write(&wrapper, PLANT_VENDOR_SYMLINK).unwrap();
    let planting = format!("python3 {} {}", wrapper.display(), runtime().join(" "));
    let check = gate(&run, "check", Some(&planting));
    assert_eq!(check.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&check.stderr).contains("dependency vendoring did not pass"),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        fs::symlink_metadata(run.join("jobs/sandbox-vendor/work/vendor/escape"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "the plant did not happen, so the probe is unmeasured"
    );
    let refusal =
        fs::read_to_string(run.join("jobs/sandbox-vendor/qualification-error.txt")).unwrap();
    assert!(refusal.contains("symlink or special file"), "{refusal}");
    assert!(!run.join("vendor").exists());
    assert!(!run.join("jobs/gate-check").exists());
}

/// Candidate toolchain configuration is refused before any job (vendoring included) exists.
fn toolchain_config_probe(home: &str, uid: u32) {
    for planted in ["rust-toolchain.toml", ".cargo/config.toml"] {
        let (_scratch, root, request) = fixture(home, uid, "toolchain", &[]);
        let repository = root.join("repo");
        fs::create_dir_all(repository.join(".cargo")).unwrap();
        fs::write(
            repository.join(planted),
            "[toolchain]\npath = \"/work/evil\"\n[build]\nrustc-wrapper = \"/src/evil\"\n",
        )
        .unwrap();
        git(&repository, &["add", planted]);
        git(
            &repository,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "plant toolchain configuration",
            ],
        );
        let run = root.join("run");
        prepare(&request, &run);
        let refused = gate(&run, "check", None);
        assert_eq!(refused.status.code(), Some(4), "{planted}");
        assert!(
            String::from_utf8_lossy(&refused.stderr)
                .contains(&format!("candidate toolchain configuration {planted}")),
            "{}",
            String::from_utf8_lossy(&refused.stderr)
        );
        assert_eq!(fs::read_dir(run.join("jobs")).unwrap().count(), 0);
    }
}
