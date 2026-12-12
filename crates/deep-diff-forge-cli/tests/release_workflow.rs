//! The release workflow keeps publication apart from compilation. GitHub grants permissions per
//! job, not per step, so a step-level `if:` cannot keep a write or OIDC token away from the build
//! scripts, proc macros and smoke-run binary of the same job; and a release published from inside
//! a matrix leg goes public before the other legs have passed. This reads the workflow's fixed
//! two-space layout (it is not a YAML executor) and checks both. It also holds the workflow's
//! triggers to what `SECURITY.md` says of them.

/// One job of a workflow: its job-level keys and every line of its body.
#[derive(Debug, Default)]
struct Job {
    name: String,
    needs: Vec<String>,
    condition: Option<String>,
    matrix: bool,
    grants: Vec<String>,
    lines: Vec<String>,
}

impl Job {
    /// The job holds a write grant or can mint an OIDC token.
    fn elevated(&self) -> bool {
        self.grants
            .iter()
            .any(|grant| grant.ends_with(": write") || grant == "write-all")
    }

    /// The job calls the action `owner/repo` (any pinned commit).
    fn uses(&self, action: &str) -> bool {
        self.lines.iter().any(|line| {
            let rest = line.trim_start();
            let rest = rest.strip_prefix("- ").unwrap_or(rest);
            rest.strip_prefix("uses:")
                .is_some_and(|target| target.trim().starts_with(&format!("{action}@")))
        })
    }

    /// The job checks out or compiles project code, or runs `cargo` or a built binary.
    fn runs_project_code(&self) -> bool {
        self.uses("actions/checkout")
            || self.uses("dtolnay/rust-toolchain")
            || self
                .lines
                .iter()
                .any(|line| line.contains("cargo ") || line.contains("target/"))
    }
}

fn jobs(workflow: &str) -> Vec<Job> {
    let mut jobs: Vec<Job> = Vec::new();
    let mut in_jobs = false;
    let mut in_grants = false;
    for line in workflow.lines() {
        if line == "jobs:" {
            in_jobs = true;
            continue;
        }
        if !in_jobs {
            continue;
        }
        if let Some(key) = line
            .strip_prefix("  ")
            .and_then(|rest| rest.strip_suffix(':'))
            && !key.starts_with(' ')
            && !key.contains(' ')
        {
            jobs.push(Job {
                name: key.to_owned(),
                ..Job::default()
            });
            in_grants = false;
            continue;
        }
        let Some(job) = jobs.last_mut() else { continue };
        job.lines.push(line.to_owned());
        if let Some(key) = line.strip_prefix("    ").filter(|k| !k.starts_with(' ')) {
            in_grants = false;
            if let Some(needs) = key.strip_prefix("needs:") {
                job.needs = needs
                    .trim()
                    .trim_matches(['[', ']'])
                    .split(',')
                    .map(|n| n.trim().to_owned())
                    .filter(|n| !n.is_empty())
                    .collect();
            } else if let Some(condition) = key.strip_prefix("if:") {
                job.condition = Some(condition.trim().to_owned());
            } else if key == "strategy:" {
                job.matrix = true;
            } else if key == "permissions:" {
                in_grants = true;
            } else if let Some(grant) = key.strip_prefix("permissions:") {
                job.grants.push(grant.trim().to_owned());
            }
        } else if in_grants
            && let Some(grant) = line.strip_prefix("      ").filter(|g| !g.starts_with(' '))
        {
            let grant = grant.split(" #").next().unwrap_or_default().trim();
            job.grants.push(grant.to_owned());
        }
    }
    jobs
}

/// Release-tag publication: the condition every publishing job must carry at job level.
const TAG_ONLY: &str = "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')";

fn check(workflow: &str) -> Vec<String> {
    let jobs = jobs(workflow);
    let mut problems = Vec::new();
    for job in &jobs {
        if job.elevated() && job.runs_project_code() {
            problems.push(format!(
                "job `{}` holds {:?} and also checks out, compiles or runs project code",
                job.name, job.grants
            ));
        }
        let publishes =
            job.uses("softprops/action-gh-release") || job.uses("actions/attest-build-provenance");
        if publishes && job.matrix {
            problems.push(format!(
                "job `{}` publishes from inside a matrix leg, before the other legs pass",
                job.name
            ));
        }
        // Matrix legs run on different runners, and their system Pythons differ: the
        // `ubuntu-22.04-arm` one is 3.10, without `tomllib` (the v0.6.0 dry run failed on it).
        if job.matrix
            && job
                .lines
                .iter()
                .any(|line| !line.trim_start().starts_with('#') && line.contains("tomllib"))
            && !job.uses("actions/setup-python")
        {
            problems.push(format!(
                "matrix job `{}` imports tomllib without actions/setup-python",
                job.name
            ));
        }
        if publishes && !job.needs.iter().any(|n| n == "build") {
            problems.push(format!(
                "job `{}` publishes without `needs: build`",
                job.name
            ));
        }
        if (publishes || job.elevated())
            && !job
                .condition
                .as_deref()
                .is_some_and(|c| c.contains(TAG_ONLY))
        {
            problems.push(format!(
                "job `{}` publishes or elevates without a job-level release-tag `if:`",
                job.name
            ));
        }
    }
    if !jobs
        .iter()
        .any(|job| job.uses("softprops/action-gh-release"))
    {
        problems.push("no job creates the GitHub Release: the reader is broken".to_owned());
    }
    problems
}

#[test]
fn the_release_publishes_after_every_target_and_compiles_without_write_grants() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../.github/workflows/release.yml"
    );
    let workflow = std::fs::read_to_string(path).unwrap();
    let problems = check(&workflow);
    assert!(problems.is_empty(), "release.yml: {problems:#?}");
}

#[test]
fn the_reader_refuses_a_build_job_that_publishes() {
    // The shape release.yml had before the split: one matrix job that compiles with write and
    // OIDC grants, then attests and uploads from each leg.
    let before = "jobs:\n  build:\n    needs: [quality]\n    permissions:\n      contents: write # assets\n      id-token: write\n    strategy:\n      fail-fast: false\n    steps:\n      - uses: actions/checkout@x\n      - run: cargo build --release\n      - name: upload\n        if: github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')\n        uses: softprops/action-gh-release@x\n";
    let problems = check(before);
    assert_eq!(problems.len(), 4, "{problems:#?}");
    let after = "jobs:\n  build:\n    permissions:\n      contents: read\n    strategy:\n      fail-fast: false\n    steps:\n      - uses: actions/checkout@x\n      - run: cargo build --release\n  release:\n    needs: build\n    if: github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')\n    permissions:\n      contents: write\n    steps:\n      - uses: actions/download-artifact@x\n      - uses: softprops/action-gh-release@x\n";
    assert_eq!(check(after), Vec::<String>::new());
    let all = "jobs:\n  release:\n    needs: build\n    if: github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')\n    permissions: write-all\n    steps:\n      - uses: dtolnay/rust-toolchain@x\n      - uses: softprops/action-gh-release@x\n";
    assert_eq!(check(all).len(), 1, "{:#?}", check(all));
    let untagged = "jobs:\n  release:\n    needs: build\n    permissions:\n      contents: write\n    steps:\n      - uses: softprops/action-gh-release@x\n";
    assert_eq!(check(untagged).len(), 1, "{:#?}", check(untagged));
    assert_eq!(
        check("jobs:\n  a:\n    steps:\n      - run: true\n").len(),
        1
    );
}

#[test]
fn the_reader_refuses_tomllib_in_a_matrix_job_without_setup_python() {
    let release = "  release:\n    needs: build\n    if: github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')\n    permissions:\n      contents: write\n    steps:\n      - uses: softprops/action-gh-release@x\n";
    let build = "jobs:\n  build:\n    strategy:\n      fail-fast: false\n    steps:\n      - run: python3 -c 'import tomllib'\n";
    let problems = check(&format!("{build}{release}"));
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(problems[0].contains("tomllib"), "{problems:#?}");
    let pinned = "jobs:\n  build:\n    strategy:\n      fail-fast: false\n    steps:\n      - uses: actions/setup-python@x\n      - run: python3 -c 'import tomllib'\n";
    assert_eq!(check(&format!("{pinned}{release}")), Vec::<String>::new());
    let commented = "jobs:\n  build:\n    strategy:\n      fail-fast: false\n    steps:\n      # not tomllib: it is missing on 3.10\n      - run: sed -n p Cargo.toml\n";
    assert_eq!(
        check(&format!("{commented}{release}")),
        Vec::<String>::new()
    );
    let single = "jobs:\n  build:\n    steps:\n      - run: python3 -c 'import tomllib'\n";
    assert_eq!(check(&format!("{single}{release}")), Vec::<String>::new());
}

/// The workflow's triggers, in the same fixed two-space layout: each two-space key of its
/// top-level `on:` block, as written, with the lines indented under it, trimmed; comments, a
/// line's trailing ` #` comment and blank lines left out. `None` when the workflow has no `on:`
/// line of its own, has two, or names its triggers in another form (`on: push`, `on: [push]`,
/// a quoted `"on":`), which this reader does not read.
fn triggers(workflow: &str) -> Option<Vec<(String, Vec<String>)>> {
    let mut found: Option<Vec<(String, Vec<String>)>> = None;
    let mut inside = false;
    for line in workflow.lines() {
        let code = line.split(" #").next().unwrap_or_default().trim_end();
        if code.trim_start().is_empty() || code.trim_start().starts_with('#') {
            continue;
        }
        if !code.starts_with(' ') {
            inside = false;
            let key = code.split(':').next().unwrap_or_default();
            if key.trim().trim_matches(['"', '\'']) == "on" {
                if code != "on:" || found.is_some() {
                    return None;
                }
                found = Some(Vec::new());
                inside = true;
            }
            continue;
        }
        let Some(events) = found.as_mut().filter(|_| inside) else {
            continue;
        };
        if let Some(event) = code.strip_prefix("  ").filter(|e| !e.starts_with(' ')) {
            events.push((event.to_owned(), Vec::new()));
        } else if let Some((_, under)) = events.last_mut() {
            under.push(code.trim().to_owned());
        }
    }
    found
}

/// `SECURITY.md`'s sentence on the release workflow's triggers.
const TRIGGER_SENTENCE: &str = "`release.yml` runs on `v*` tags and on manual `workflow_dispatch`.";

/// What the sentence allows, in the reader's terms: a push of tags matching `v*` (no branch, no
/// other tag pattern), and a manual dispatch; nothing else.
const TRIGGERS: &[(&str, &[&str])] = &[("push:", &["tags: ['v*']"]), ("workflow_dispatch:", &[])];

fn trigger_problems(workflow: &str) -> Vec<String> {
    let Some(events) = triggers(workflow) else {
        return vec!["no `on:` block in the two-space layout this reader reads".to_owned()];
    };
    let mut problems = Vec::new();
    for (event, under) in &events {
        match TRIGGERS.iter().find(|(allowed, _)| allowed == event) {
            None => problems.push(format!(
                "the workflow runs on `{event}` {under:?}, which SECURITY.md does not name"
            )),
            Some((_, says)) if under != says => problems.push(format!(
                "`{event}` is {under:?}, where SECURITY.md allows {says:?}"
            )),
            Some(_) => {}
        }
    }
    for (allowed, _) in TRIGGERS {
        let named = events.iter().filter(|(event, _)| event == allowed).count();
        if named != 1 {
            problems.push(format!(
                "`{allowed}` is named {named} times, where SECURITY.md names it once"
            ));
        }
    }
    problems
}

#[test]
fn the_release_runs_only_on_v_tags_and_manual_dispatch() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let security = std::fs::read_to_string(format!("{root}/SECURITY.md")).unwrap();
    let words = security.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        words.contains(TRIGGER_SENTENCE),
        "SECURITY.md no longer says {TRIGGER_SENTENCE:?}: hold this check to what it says now"
    );
    let workflow =
        std::fs::read_to_string(format!("{root}/.github/workflows/release.yml")).unwrap();
    assert_eq!(trigger_problems(&workflow), Vec::<String>::new());
}

#[test]
fn the_trigger_reader_reports_every_other_trigger() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../.github/workflows/release.yml"
    );
    let workflow = std::fs::read_to_string(path).unwrap();
    let tags = "  push:\n    tags: ['v*']\n";
    let dispatch = "  workflow_dispatch:\n";
    // (what is altered, the text it replaces, its replacement, a word of the problem)
    for (case, from, to, says) in [
        (
            "a branch push added",
            tags,
            "  push:\n    tags: ['v*']\n    branches: [main]\n",
            "branches: [main]",
        ),
        ("every push, unfiltered", tags, "  push:\n", "`push:` is []"),
        (
            "the tag pattern widened to `*`",
            tags,
            "  push:\n    tags: ['*']\n",
            "tags: ['*']",
        ),
        (
            "a second tag pattern",
            tags,
            "  push:\n    tags: ['v*', '*']\n",
            "tags: ['v*', '*']",
        ),
        (
            "pull_request_target added",
            dispatch,
            "  workflow_dispatch:\n  pull_request_target:\n",
            "pull_request_target",
        ),
        (
            "pull_request added",
            dispatch,
            "  pull_request:\n    branches: [main]\n  workflow_dispatch:\n",
            "`pull_request:`",
        ),
        (
            "a schedule added",
            dispatch,
            "  workflow_dispatch:\n  schedule:\n    - cron: '0 3 * * *'\n",
            "`schedule:`",
        ),
        (
            "workflow_dispatch removed",
            dispatch,
            "",
            "`workflow_dispatch:` is named 0 times",
        ),
        (
            "the triggers in a form the reader does not read",
            "\non:\n",
            "\non: [push, workflow_dispatch]\nx:\n",
            "no `on:` block",
        ),
    ] {
        assert!(
            workflow.contains(from),
            "{case}: release.yml has no {from:?}"
        );
        let altered = workflow.replacen(from, to, 1);
        let problems = trigger_problems(&altered);
        assert!(
            problems.iter().any(|p| p.contains(says)),
            "{case}: {problems:#?}"
        );
    }
}

/// Every `runs-on:` label and matrix `os:` value that floats: a `-latest` label moves to a new
/// major image when GitHub repoints it, so the same commit builds and tests on a different
/// system without any change in this repository.
fn floating_runner_labels(workflow: &str) -> Vec<String> {
    workflow
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| {
            let at = line
                .find("runs-on:")
                .map(|i| i + "runs-on:".len())
                .or_else(|| line.find("{ os:").map(|i| i + "{ os:".len()))?;
            let label = line[at..]
                .split([',', '}'])
                .next()
                .unwrap_or_default()
                .trim();
            label.ends_with("-latest").then(|| label.to_owned())
        })
        .collect()
}

#[test]
fn no_workflow_runs_on_a_floating_runner_label() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.github/workflows");
    let mut read = 0;
    for name in ["ci.yml", "release.yml", "campaign.yml", "codeql.yml"] {
        let workflow = std::fs::read_to_string(format!("{dir}/{name}")).unwrap();
        assert_eq!(
            floating_runner_labels(&workflow),
            Vec::<String>::new(),
            "{name}"
        );
        read += 1;
    }
    assert_eq!(read, 4);
}

#[test]
fn the_runner_reader_finds_a_floating_label() {
    let workflow = "jobs:\n  macos:\n    runs-on: macos-latest\n  build:\n    strategy:\n      matrix:\n        include:\n          - { os: ubuntu-latest, target: x }\n          - { os: macos-26, target: y }\n  pinned:\n    runs-on: ubuntu-24.04\n    # runs-on: windows-latest is a comment\n";
    assert_eq!(
        floating_runner_labels(workflow),
        vec!["macos-latest".to_owned(), "ubuntu-latest".to_owned()]
    );
}

/// The value of `codegen-units` in the `[profile.release]` section of a Cargo manifest.
fn release_codegen_units(manifest: &str) -> Option<String> {
    let mut in_release = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_release = line == "[profile.release]";
        } else if let (true, Some(value)) = (in_release, line.strip_prefix("codegen-units")) {
            return value
                .trim_start()
                .strip_prefix('=')
                .map(|v| v.trim().to_owned());
        }
    }
    None
}

/// Release binaries are built from one codegen unit (see the workspace manifest): with the
/// default, a change to unrelated code made the shipped parser 27% slower (PR #101, measured).
#[test]
fn release_binaries_are_built_from_one_codegen_unit() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml")).unwrap();
    assert_eq!(release_codegen_units(&manifest).as_deref(), Some("1"));
}

#[test]
fn the_profile_reader_finds_only_the_release_setting() {
    let manifest = "[profile.dev]\ncodegen-units = 4\n\n[profile.release]\nlto = true\ncodegen-units = 16\n[workspace]\n";
    assert_eq!(release_codegen_units(manifest).as_deref(), Some("16"));
    assert_eq!(
        release_codegen_units("[profile.dev]\ncodegen-units = 1\n"),
        None
    );
}

// --- what both runs do, what a tag run attests, who waits for the `release` environment
// (SECURITY.md's paragraphs on release.yml; lane T3e of 0.11.1) ---------------------------

fn release_jobs() -> Vec<Job> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../.github/workflows/release.yml"
    );
    jobs(&std::fs::read_to_string(path).unwrap())
}

/// The job named `name`.
fn job<'a>(jobs: &'a [Job], name: &str) -> &'a Job {
    jobs.iter()
        .find(|job| job.name == name)
        .unwrap_or_else(|| panic!("release.yml has no job `{name}`"))
}

/// The steps of a job, each as its lines without comment lines (a step starts at `      - `).
fn steps(job: &Job) -> Vec<Vec<&str>> {
    let mut steps: Vec<Vec<&str>> = Vec::new();
    for line in &job.lines {
        if line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with("      - ") {
            steps.push(Vec::new());
        }
        if let Some(step) = steps.last_mut() {
            step.push(line);
        }
    }
    steps
}

/// The step whose `name:` is `name`.
fn step<'a>(job: &'a Job, name: &str) -> Vec<&'a str> {
    steps(job)
        .into_iter()
        .find(|lines| {
            lines.iter().any(|line| {
                let rest = line.trim_start();
                rest.strip_prefix("- ").unwrap_or(rest) == format!("name: {name}")
            })
        })
        .unwrap_or_else(|| panic!("job `{}` has no step `{name}`", job.name))
}

/// The values of `key` in a step: its inline value, or the lines of its `|` block.
fn values(step: &[&str], key: &str) -> Vec<String> {
    let head = format!("{key}:");
    let Some(at) = step.iter().position(|line| {
        line.trim_start() == head || line.trim_start().starts_with(&format!("{head} "))
    }) else {
        return Vec::new();
    };
    let value = step[at].trim_start()[head.len()..].trim();
    if value != "|" {
        return vec![value.to_owned()];
    }
    let indent = step[at].len() - step[at].trim_start().len();
    step[at + 1..]
        .iter()
        .take_while(|line| line.len() - line.trim_start().len() > indent)
        .map(|line| line.trim().to_owned())
        .collect()
}

/// Whether a step carries its own `if:`.
fn conditional(step: &[&str]) -> bool {
    step.iter().any(|line| {
        let rest = line.trim_start();
        rest.strip_prefix("- ").unwrap_or(rest).starts_with("if:")
    })
}

/// SECURITY.md: "Both runs repeat the full `ci.yml` quality workflow and a supply-chain gate,
/// build four targets, run every binary (the `x86_64` macOS one under Rosetta 2), hold the Linux
/// ones to the glibc floor, and verify every archive's SHA-256." The call of ci.yml, the four
/// targets, the unconditional smoke and the glibc floor are held by `crate_edges.rs`
/// (`a_release_runs_every_ci_job_but_the_launchd_smoke`,
/// `release_publication_is_owner_gated_and_the_dry_run_publishes_nothing`); this holds the rest:
/// both runs run the gates and the build, the build waits for both gates, what the supply-chain
/// gate runs, the Rosetta row, and both checksum tools of the package step.
#[test]
fn both_release_runs_gate_build_run_and_check_every_target() {
    let jobs = release_jobs();
    for name in ["quality", "supply-chain", "build"] {
        assert_eq!(
            job(&jobs, name).condition,
            None,
            "job `{name}` has a job-level `if:`: a tag run and a dispatched run must both run it"
        );
    }
    assert_eq!(
        job(&jobs, "build").needs,
        ["quality", "supply-chain"],
        "the build waits for the quality workflow and the supply-chain gate"
    );
    let gate = job(&jobs, "supply-chain");
    let gate_steps = steps(gate);
    for command in [
        "cargo deny --manifest-path fuzz/Cargo.toml --locked check",
        "cargo audit --deny warnings",
        "cargo audit --deny warnings --file fuzz/Cargo.lock",
    ] {
        assert!(
            gate_steps
                .iter()
                .any(|lines| !conditional(lines) && values(lines, "run") == [command]),
            "the supply-chain gate does not run `{command}` in every run"
        );
    }
    assert!(
        gate_steps.iter().any(|lines| !conditional(lines)
            && lines
                .iter()
                .any(|l| l.contains("uses: EmbarkStudios/cargo-deny-action@"))
            && values(lines, "command") == ["check"]),
        "the supply-chain gate does not run cargo-deny's check on the workspace in every run"
    );
    let build = job(&jobs, "build");
    let rosetta: Vec<&String> = build
        .lines
        .iter()
        .filter(|line| line.contains("target: x86_64-apple-darwin,"))
        .collect();
    assert!(
        rosetta.len() == 1
            && rosetta[0].contains("{ os: macos-")
            && rosetta[0].contains("run_under: \"arch -x86_64\""),
        "the x86_64 macOS binary is run under Rosetta 2 on a macOS runner: {rosetta:?}"
    );
    let smoke = step(build, "smoke the release binary");
    let runs: Vec<&&str> = smoke
        .iter()
        .filter(|line| line.contains("\"${bin}\" --"))
        .collect();
    assert!(
        runs.len() >= 2
            && runs
                .iter()
                .all(|line| line.contains("${RUN_UNDER} \"${bin}\" --")),
        "every run of the binary goes through RUN_UNDER: {runs:#?}"
    );
    let package = step(build, "package");
    for check in [
        "sha256sum -c \"${dist}.tar.gz.sha256\"",
        "shasum -a 256 -c \"${dist}.tar.gz.sha256\"",
    ] {
        assert!(
            package.iter().any(|line| line.trim() == check),
            "the package step does not verify the archive with `{check}` (Linux runners have \
             sha256sum, macOS ones shasum)"
        );
    }
}

/// SECURITY.md: "Release archives, checksums, and the generated SPDX SBOM receive GitHub build
/// provenance attestations on tag runs." (Before this, deleting both attestation steps left
/// every test green: audit 2 of U1.)
#[test]
fn a_tag_run_attests_every_archive_checksum_and_the_sbom_it_publishes() {
    let jobs = release_jobs();
    let release = job(&jobs, "release");
    assert!(
        release
            .condition
            .as_deref()
            .is_some_and(|c| c.contains(TAG_ONLY)),
        "the attesting job runs on a pushed `v*` tag"
    );
    let mut attested = Vec::new();
    let mut uploaded = Vec::new();
    for lines in steps(release) {
        if lines
            .iter()
            .any(|l| l.contains("uses: actions/attest-build-provenance@"))
        {
            assert!(
                !conditional(&lines),
                "an attestation step has its own `if:`: {lines:#?}"
            );
            attested.extend(values(&lines, "subject-path"));
        }
        if lines
            .iter()
            .any(|l| l.contains("uses: softprops/action-gh-release@"))
        {
            uploaded.extend(values(&lines, "files"));
        }
    }
    attested.sort();
    uploaded.sort();
    let published = [
        "dist/deep-diff-forge-*.tar.gz",
        "dist/deep-diff-forge-*.tar.gz.sha256",
        "dist/sbom.spdx.json",
    ];
    assert_eq!(uploaded, published, "what the GitHub Release publishes");
    assert_eq!(
        attested, published,
        "every published file (archives, checksums, the SBOM) is attested, and nothing else"
    );
    // The SBOM is the one the build generated and handed over.
    let build = job(&jobs, "build");
    let generate = step(
        build,
        "generate SPDX SBOM (single canonical release artifact)",
    );
    assert_eq!(
        values(&generate, "run"),
        ["python3 scripts/security/generate_spdx_sbom.py"]
    );
    assert_eq!(
        values(&step(build, "keep the SBOM for the release job"), "name"),
        ["sbom"]
    );
    assert_eq!(values(&step(release, "fetch the SBOM"), "name"), ["sbom"]);
}

/// SECURITY.md: "Only the `publish` job uses that environment; the build, attestation and
/// GitHub Release upload do not wait for it." That `publish` runs in it, and fails an open gate
/// without a token, is `crate_edges.rs` and `repo_scripts.rs`
/// (`an_open_crates_io_gate_without_a_token_fails_before_publishing`).
#[test]
fn only_the_publish_job_waits_for_the_release_environment() {
    let jobs = release_jobs();
    let in_environment: Vec<&str> = jobs
        .iter()
        .filter(|job| {
            job.lines
                .iter()
                .any(|line| line.starts_with("    environment:"))
        })
        .map(|job| job.name.as_str())
        .collect();
    assert_eq!(
        in_environment,
        ["publish"],
        "only the publish job may wait for an environment's approval"
    );
    for job in &jobs {
        assert!(
            !job.needs.iter().any(|need| need == "publish"),
            "job `{}` waits for the publish job",
            job.name
        );
    }
    let needs_read = jobs.iter().filter(|job| !job.needs.is_empty()).count();
    assert!(
        needs_read >= 3,
        "only {needs_read} `needs:` read: the reader is broken"
    );
}

#[test]
fn the_step_readers_read_names_values_and_conditions() {
    let workflow = "jobs:\n  a:\n    steps:\n      # - name: commented\n      - name: one\n        if: x\n        with:\n          subject-path: |\n            p/a\n            p/b\n          name: sbom\n      - name: two\n        run: cargo x\n";
    let jobs = jobs(workflow);
    let one = step(&jobs[0], "one");
    assert!(conditional(&one));
    assert_eq!(values(&one, "subject-path"), ["p/a", "p/b"]);
    // A step's own `- name:` is not a value of the step: `name:` under `with:` is.
    assert_eq!(values(&one, "name"), ["sbom"]);
    let two = step(&jobs[0], "two");
    assert!(!conditional(&two));
    assert_eq!(values(&two, "run"), ["cargo x"]);
    assert_eq!(values(&two, "with"), Vec::<String>::new());
    assert_eq!(steps(&jobs[0]).len(), 2);
}

/// Vesper L-02: release binaries must not leak builder-specific paths (`HOME`, `CARGO_HOME`,
/// `RUSTUP_HOME`, workspace/export root). Both `release.yml`'s `build` job and
/// `scripts/release_local.sh` set deterministic `--remap-path-prefix` flags in `RUSTFLAGS`
/// (with the broader `$HOME` prefix before narrower prefixes so rustc's last-match-wins rule
/// preserves `/cargo`, `/rustup`, and `/ddf-src`) and verify zero leaked builder paths in the
/// built binary.
#[test]
fn release_builds_remap_and_verify_zero_builder_path_leaks() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let jobs = release_jobs();
    let build = job(&jobs, "build");

    let build_step = step(build, "build release binary");
    let build_run = values(&build_step, "run").join("\n");
    assert!(
        build_run.contains("CARGO_ENCODED_RUSTFLAGS=")
            && build_run.contains("--remap-path-prefix=")
            && build_run.contains("CFLAGS=")
            && build_run.contains("CXXFLAGS=")
            && build_run.contains("-ffile-prefix-map=")
            && build_run.contains("os.path.realpath")
            && build_run.contains("sorted("),
        "release.yml's `build release binary` step must pass sorted `--remap-path-prefix=` via CARGO_ENCODED_RUSTFLAGS and `-ffile-prefix-map=` via CFLAGS/CXXFLAGS:\n{build_run}"
    );
    for target_prefix in ["/home", "/rustup", "/cargo", "/ddf-src"] {
        assert!(
            build_run.contains(target_prefix),
            "release.yml's `build release binary` step does not remap to `{target_prefix}`:\n{build_run}"
        );
    }

    let smoke_step = step(build, "smoke the release binary");
    let smoke_run = values(&smoke_step, "run").join("\n");
    assert!(
        smoke_run.contains("grep -aFq")
            && smoke_run.contains("HOME")
            && smoke_run.contains("CARGO_HOME")
            && smoke_run.contains("os.path.realpath")
            && smoke_run.contains("builder path leaked into release binary"),
        "release.yml's `smoke the release binary` step must reject leaked builder paths:\n{smoke_run}"
    );

    let script = std::fs::read_to_string(format!("{root}/scripts/release_local.sh")).unwrap();
    let code: String = script
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        code.contains("CARGO_ENCODED_RUSTFLAGS=")
            && code.contains("--remap-path-prefix=")
            && code.contains("CFLAGS=")
            && code.contains("CXXFLAGS=")
            && code.contains("-ffile-prefix-map=")
            && code.contains("os.path.realpath")
            && code.contains("sorted("),
        "scripts/release_local.sh must pass sorted `--remap-path-prefix=` via CARGO_ENCODED_RUSTFLAGS and `-ffile-prefix-map=` via CFLAGS/CXXFLAGS"
    );
    for target_prefix in ["/home", "/rustup", "/cargo", "/ddf-src"] {
        assert!(
            code.contains(target_prefix),
            "scripts/release_local.sh does not remap to `{target_prefix}`"
        );
    }
    assert!(
        code.contains("grep -aFq")
            && code.contains("HOME")
            && code.contains("CARGO_HOME")
            && code.contains("builder path leaked into release binary"),
        "scripts/release_local.sh must verify zero leaked HOME/CARGO_HOME paths in the binary"
    );
}
