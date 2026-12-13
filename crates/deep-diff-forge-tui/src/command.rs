//! The command palette: in-cockpit access to the whole engine.
//!
//! Each [`Command`] runs a real deep-diff-forge capability against the loaded
//! review — graph ranking, dimensional clustering, the `review.v0` JSON
//! document, the agent-note inventory, the L9 learning store, and the maturity
//! ladder — and returns a [`CommandOutput`] (a title plus text lines) for the
//! result panel. Everything runs in-process and read-only; no files are written
//! and patch truth is never mutated.

use crate::state::ReviewApp;
use deep_diff_forge_agent::{GroundingLevel, anchor_path, grounding_of, source_of};
use deep_diff_forge_cluster::{dimension_label, join_label, parallelism_label, run_risk_cluster};
use deep_diff_forge_core::{JoinPolicy, MaturityLevel, Parallelism, PatchLineKind};
use deep_diff_forge_daemon::{SocketLocation, request};
use deep_diff_forge_graph::change_counts;
use deep_diff_forge_learning::{LearningReport, store};
use deep_diff_forge_syntax::{SyntaxOptions, analyze};

/// The maturity level this build declares (kept in step with the CLI).
const CURRENT_MATURITY: MaturityLevel = MaturityLevel::L9;

/// The maturity ladder, lowest to highest.
const LADDER: [MaturityLevel; 10] = [
    MaturityLevel::L0,
    MaturityLevel::L1,
    MaturityLevel::L2,
    MaturityLevel::L3,
    MaturityLevel::L4,
    MaturityLevel::L5,
    MaturityLevel::L6,
    MaturityLevel::L7,
    MaturityLevel::L8,
    MaturityLevel::L9,
];

/// A capability runnable from the cockpit palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Ranked file list with scores and risk signals.
    Rank,
    /// Tree-sitter symbol outline of the selected file's changed regions.
    Outline,
    /// Dimensional cluster run summary.
    Cluster,
    /// Review statistics (files, ±lines, hunks, notes, by status).
    Summary,
    /// The full engine-annotation inventory.
    Notes,
    /// The `deep-diff-forge.review.v0` JSON document.
    ReviewJson,
    /// Live UDS daemon health and status.
    Daemon,
    /// The L9 learning store's per-strategy scores.
    Learning,
    /// The maturity ladder and the current level.
    Maturity,
}

impl Command {
    /// Every command, in palette order.
    #[must_use]
    pub fn all() -> [Command; 9] {
        [
            Self::Rank,
            Self::Outline,
            Self::Cluster,
            Self::Summary,
            Self::Notes,
            Self::ReviewJson,
            Self::Daemon,
            Self::Learning,
            Self::Maturity,
        ]
    }

    /// Short palette label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Rank => "rank",
            Self::Outline => "outline",
            Self::Cluster => "cluster",
            Self::Summary => "summary",
            Self::Notes => "notes",
            Self::ReviewJson => "review json",
            Self::Daemon => "daemon",
            Self::Learning => "learning",
            Self::Maturity => "maturity",
        }
    }

    /// Command family shown in menus/help.
    #[must_use]
    pub fn menu(self) -> &'static str {
        match self {
            Self::Rank | Self::Summary | Self::ReviewJson => "File",
            Self::Outline | Self::Cluster | Self::Notes => "Agent",
            Self::Daemon | Self::Learning | Self::Maturity => "Help",
        }
    }

    /// Palette access hint. Commands are launched through `:`, then row
    /// selection, so this stays honest until direct bindings are added.
    #[must_use]
    pub fn shortcut(self) -> &'static str {
        ":"
    }

    /// One-line description shown next to the label.
    #[must_use]
    pub fn hint(self) -> &'static str {
        match self {
            Self::Rank => "files by review priority, with risk signals",
            Self::Outline => "symbols in the selected file's changes (tree-sitter)",
            Self::Cluster => "parallel dimensional lanes + receipt",
            Self::Summary => "counts: files, ± lines, hunks, notes",
            Self::Notes => "every engine annotation + grounding",
            Self::ReviewJson => "the review.v0 machine document",
            Self::Daemon => "live UDS daemon health + status",
            Self::Learning => "L9 strategy scores from the local store",
            Self::Maturity => "the L0–L9 ladder and current level",
        }
    }
}

/// The text result of running a command: a title and body lines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandOutput {
    /// Panel title.
    pub title: String,
    /// Panel body, one entry per line. Rendered terminal-safe by the caller.
    pub lines: Vec<String>,
}

/// Run `command` against the loaded review, with each output line's grounding level when it heads
/// a note (the `notes` panel's headings, which the panel colours by that level; no other command
/// has marks).
pub(crate) fn run_marked(
    command: Command,
    app: &ReviewApp,
) -> (CommandOutput, Vec<Option<GroundingLevel>>) {
    let out = match command {
        Command::Rank => rank_output(app),
        Command::Outline => outline_output(app),
        Command::Cluster => cluster_output(app),
        Command::Summary => summary_output(app),
        Command::Notes => return notes_output(app),
        Command::ReviewJson => review_json_output(app),
        Command::Daemon => daemon_output(),
        Command::Learning => learning_output(),
        Command::Maturity => maturity_output(),
    };
    (out, Vec::new())
}

fn outline_output(app: &ReviewApp) -> CommandOutput {
    let Some(file) = app.selected_content() else {
        return CommandOutput {
            title: "outline".to_string(),
            lines: vec!["no file selected".to_string()],
        };
    };
    // Reconstruct the new-side content (context + added lines) and parse it.
    // This shows the symbols a change touches; line numbers are intentionally
    // omitted because the reconstruction has gaps between hunks.
    let mut source = String::new();
    for hunk in &file.patch_twin.hunks {
        for line in &hunk.lines {
            if line.kind != PatchLineKind::Removed {
                source.push_str(&line.text);
                source.push('\n');
            }
        }
    }
    let analysis = analyze(&file.path, &source, SyntaxOptions::default());
    let mut lines = vec![
        format!("file:     {}", file.path),
        format!("language: {}", analysis.language.name()),
        "symbols in the changed / new-side content:".to_string(),
        String::new(),
    ];
    for symbol in &analysis.symbols {
        lines.push(format!("{:<10} {}", symbol.kind, symbol.name));
    }
    if analysis.symbols.is_empty() {
        lines.push("(no symbols detected in the changed regions)".to_string());
    }
    CommandOutput {
        title: format!("outline · {}", file.path),
        lines,
    }
}

fn daemon_output() -> CommandOutput {
    let title = "daemon · UDS JSON-RPC".to_string();
    let location = match SocketLocation::resolve(None) {
        Ok(location) => location,
        Err(err) => {
            return CommandOutput {
                title,
                lines: vec![format!("cannot resolve daemon socket: {err}")],
            };
        }
    };
    let mut lines = vec![
        format!("socket: {}", location.path().display()),
        String::new(),
    ];
    for (label, body) in [
        ("health", r#"{"id":1,"method":"daemon.health"}"#),
        ("status", r#"{"id":2,"method":"daemon.status"}"#),
    ] {
        match request(&location, body) {
            Ok(response) => lines.push(format!("{label}: {response}")),
            Err(err) => lines.push(format!("{label}: not reachable ({err})")),
        }
    }
    CommandOutput { title, lines }
}

fn signals_of(rf: &deep_diff_forge_graph::RankedFile) -> String {
    rf.signals
        .iter()
        .map(|s| s.label())
        .collect::<Vec<_>>()
        .join(",")
}

fn rank_output(app: &ReviewApp) -> CommandOutput {
    let mut lines = Vec::with_capacity(app.file_count() + 1);
    lines.push("score  status     ±lines  path  [signals]".to_string());
    for (i, rf) in app.files().iter().enumerate() {
        let (add, del) = change_counts(&app.content()[i]);
        lines.push(format!(
            "{:>5}  {:<9}  +{:<4} -{:<4} {}  [{}]",
            rf.score,
            rf.status.label(),
            add,
            del,
            rf.path,
            signals_of(rf),
        ));
    }
    CommandOutput {
        title: format!("rank · {} file(s) by review priority", app.file_count()),
        lines,
    }
}

fn cluster_output(app: &ReviewApp) -> CommandOutput {
    let run = run_risk_cluster(
        app.content(),
        Parallelism::Auto,
        JoinPolicy::RankedReviewOrder,
    );
    let dims = run
        .receipt
        .dimensions
        .iter()
        .map(|d| dimension_label(*d))
        .collect::<Vec<_>>()
        .join(" ");
    let mut lines = vec![
        format!("dimensions:  {dims}"),
        format!(
            "parallelism: {} · workers: {} · join: {}",
            parallelism_label(run.receipt.parallelism),
            run.receipt.worker_count,
            join_label(run.receipt.join_policy),
        ),
        format!("files:       {}", run.receipt.file_count),
        String::new(),
    ];
    for rf in &run.ranked {
        lines.push(format!(
            "{:>5}  {}  [{}]",
            rf.score,
            rf.path,
            signals_of(rf)
        ));
    }
    CommandOutput {
        title: format!("cluster · {} dimension(s)", run.receipt.dimensions.len()),
        lines,
    }
}

fn summary_output(app: &ReviewApp) -> CommandOutput {
    let mut add_total = 0;
    let mut del_total = 0;
    let mut hunks = 0;
    for file in app.content() {
        let (a, d) = change_counts(file);
        add_total += a;
        del_total += d;
        hunks += file.patch_twin.hunks.len();
    }
    let lines = vec![
        format!("files:    {}", app.file_count()),
        format!("additions: +{add_total}"),
        format!("deletions: -{del_total}"),
        format!("hunks:    {hunks}"),
        format!("notes:    {}", app.annotations().len()),
    ];
    CommandOutput {
        title: "summary · review statistics".to_string(),
        lines,
    }
}

/// Each note as a heading (source, grounding word, path) and its body indented by four spaces;
/// the panel keeps that indent on every row the body wraps into, so a body can never put a row
/// where headings begin, and colours each heading by its level (lane TUI round 2, row 1).
fn notes_output(app: &ReviewApp) -> (CommandOutput, Vec<Option<GroundingLevel>>) {
    let mut lines = Vec::new();
    let mut marks = Vec::new();
    for note in app.annotations() {
        let level = grounding_of(note);
        lines.push(format!(
            "{} · {} · {}",
            source_of(note).label(),
            level.label(),
            anchor_path(&note.anchor),
        ));
        marks.push(Some(level));
        lines.push(format!("    {}", crate::notes::shown_body(note)));
        marks.push(None);
    }
    if lines.is_empty() {
        lines.push("no engine notes for this review".to_string());
        marks.push(None);
    }
    let out = CommandOutput {
        title: format!("notes · {} annotation(s)", app.annotations().len()),
        lines,
    };
    (out, marks)
}

fn review_json_output(app: &ReviewApp) -> CommandOutput {
    let json = deep_diff_forge_patch::to_json(app.content());
    CommandOutput {
        title: "review json · deep-diff-forge.review.v0".to_string(),
        lines: json.lines().map(str::to_string).collect(),
    }
}

fn learning_output() -> CommandOutput {
    let title = "learning · L9 strategy scores".to_string();
    let report = match store::learning_dir().and_then(|dir| LearningReport::from_dir(&dir)) {
        Ok(report) => report,
        Err(err) => {
            return CommandOutput {
                title,
                lines: store_error_lines(&err),
            };
        }
    };
    let mut lines = vec![
        format!("receipts: {}", report.total_receipts),
        format!(
            "trusted:  {}",
            report
                .trusted_default
                .map_or("none (insufficient evidence)", |s| s.label())
        ),
        String::new(),
        "strategy  samples  accept  helpful  fallback  revisit".to_string(),
    ];
    for s in &report.scores {
        lines.push(format!(
            "{:<8}  {:>7}  {:>6.2}  {:>7.2}  {:>8.2}  {:>7.2}",
            s.strategy.label(),
            s.samples,
            s.acceptance_rate,
            s.helpful_rate,
            s.fallback_rate,
            s.revisit_rate,
        ));
    }
    CommandOutput { title, lines }
}

/// What the learning panel says of a store it cannot read (lane TUI-W row 7, register KI-332):
/// for a store over one of its budgets, the learning crate's own sentence (the one `learn status`
/// prints): the file, the cause and what its user can do; for any other error, the error and
/// where to read its cause. Never "feed it with `learn record`": recording into a store that
/// cannot be read is refused.
fn store_error_lines(err: &deep_diff_forge_learning::LearningError) -> Vec<String> {
    if let Some(words) =
        store::store_refusal(err).and_then(|why| store::read_refusal_words(&why, ""))
    {
        let file = store::learning_dir()
            .map(|dir| format!(" {:?}", store::receipts_path(&dir).to_string_lossy()))
            .unwrap_or_default();
        return vec![format!("the learning store{file} {words}")];
    }
    vec![
        format!("no readable learning store: {err}"),
        "`deep-diff-forge learn status` names the cause.".to_string(),
    ]
}

fn maturity_output() -> CommandOutput {
    let mut lines = Vec::with_capacity(LADDER.len());
    for level in LADDER {
        let marker = if level == CURRENT_MATURITY {
            "▶"
        } else {
            " "
        };
        lines.push(format!("{marker} {:<3} {}", level.as_str(), level.name()));
    }
    CommandOutput {
        title: format!(
            "maturity · current {} ({})",
            CURRENT_MATURITY.as_str(),
            CURRENT_MATURITY.name()
        ),
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command's output alone.
    fn run(command: Command, app: &ReviewApp) -> CommandOutput {
        run_marked(command, app).0
    }
    use deep_diff_forge_patch::parse;

    const DIFF: &str = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n keep\n-old\n+new\n";

    fn app() -> ReviewApp {
        let files = parse(DIFF).unwrap();
        // (the cockpit builds the engine's notes itself: KI-253)
        ReviewApp::from_review_with_annotations(&files, Vec::new())
    }

    fn body(out: &CommandOutput) -> String {
        out.lines.join("\n")
    }

    #[test]
    fn all_commands_have_label_and_hint() {
        for c in Command::all() {
            assert_ne!(c.label().len(), 0);
            assert_ne!(c.hint().len(), 0);
            assert_ne!(c.menu().len(), 0);
            assert_eq!(c.shortcut(), ":");
        }
        assert_eq!(Command::all().len(), 9);
    }

    #[test]
    fn outline_lists_changed_symbols() {
        // A diff that adds a function should surface that function in the outline.
        let src = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,3 @@\n keep\n+pub fn added_fn() {}\n+struct Added;\n";
        let files = parse(src).unwrap();
        let a = ReviewApp::from_review(&files);
        let out = run(Command::Outline, &a);
        assert!(out.title.contains("outline"));
        let b = body(&out);
        assert!(b.contains("rust"));
        assert!(
            b.contains("added_fn"),
            "added function should be in the outline: {b}"
        );
    }

    #[test]
    fn daemon_is_fail_soft_without_a_daemon() {
        // Whether or not a daemon is up, this must never panic and must title.
        let out = run(Command::Daemon, &app());
        assert!(out.title.contains("daemon"));
        assert_ne!(out.lines.len(), 0);
    }

    #[test]
    fn rank_lists_the_file_with_score() {
        let out = run(Command::Rank, &app());
        assert!(out.title.contains("rank"));
        assert!(body(&out).contains("src/lib.rs"));
        assert!(body(&out).contains("public_api_surface"));
    }

    #[test]
    fn cluster_reports_dimensions_and_workers() {
        let out = run(Command::Cluster, &app());
        assert!(body(&out).contains("dimensions:"));
        assert!(body(&out).contains("workers:"));
        assert!(body(&out).contains("src/lib.rs"));
    }

    #[test]
    fn summary_counts_files_and_lines() {
        let out = run(Command::Summary, &app());
        let b = body(&out);
        assert!(b.contains("files:    1"));
        assert!(b.contains("+1"));
        assert!(b.contains("-1"));
    }

    #[test]
    fn notes_lists_engine_annotations() {
        let out = run(Command::Notes, &app());
        assert!(
            body(&out).contains("system · grounded · src/lib.rs"),
            "{}",
            body(&out)
        );
        assert!(body(&out).contains("Public API"));
    }

    /// Lane TUI, TUI-01: the `notes` command gives each note the word the note box gives it,
    /// from the one function; no member that tries to be the engine is listed as the engine's.
    #[test]
    fn notes_never_list_an_agent_as_the_engine() {
        let (files, notes, engine) = crate::notes::adversary::notes();
        // The members as a caller passes them; the cockpit builds the engine's note itself.
        let app = ReviewApp::from_review_with_annotations(&files, notes[engine..].to_vec());
        let out = run(Command::Notes, &app);
        let heads: Vec<&String> = out.lines.iter().step_by(2).collect();
        assert_eq!(heads.len(), engine + crate::notes::adversary::MEMBERS.len());
        assert_eq!(heads[0], "system · grounded · src/lib.rs");
        for head in &heads[engine..] {
            assert_eq!(head.as_str(), "agent · ungrounded · src/lib.rs");
        }
    }

    #[test]
    fn notes_empty_review_is_graceful() {
        let files = parse("--- a/x.txt\n+++ b/x.txt\n@@ -1,1 +1,1 @@\n-a\n+b\n").unwrap();
        let plain = ReviewApp::from_review(&files);
        let out = run(Command::Notes, &plain);
        assert!(body(&out).contains("no engine notes"));
    }

    #[test]
    fn review_json_is_the_v0_document() {
        let out = run(Command::ReviewJson, &app());
        let b = body(&out);
        assert!(b.contains("deep-diff-forge.review.v0"));
        assert!(b.contains("\"path\""));
    }

    #[test]
    fn learning_is_fail_soft() {
        // Whether or not a store exists, this must never panic and must title.
        let out = run(Command::Learning, &app());
        assert!(out.title.contains("learning"));
        assert_ne!(out.lines.len(), 0);
    }

    /// Register KI-332 (lane TUI-W row 7): a store the readers refuse gets the learning crate's
    /// own sentence (the cause and what its user can do, as `learn status` prints it), never
    /// "feed it with `learn record`" (which such a store refuses); any other error names where
    /// its cause is read.
    #[test]
    fn an_over_budget_store_gets_its_remedy_not_feed_it() {
        use deep_diff_forge_learning::LearningError;
        use deep_diff_forge_learning::store::StoreRefusal;
        for (why, words) in [
            (
                StoreRefusal::RecordsOver,
                "remove complete receipts until the store is within its budgets",
            ),
            (
                StoreRefusal::BytesOver,
                "remove lines from it (complete receipts, or blank lines) until it is within 64 MiB",
            ),
            (
                StoreRefusal::LineOver,
                "remove that line yourself, or move the file aside",
            ),
        ] {
            let err: LearningError =
                std::io::Error::new(std::io::ErrorKind::InvalidData, why).into();
            let lines = store_error_lines(&err).join("\n");
            assert!(lines.contains(words), "{lines}");
            assert!(lines.starts_with("the learning store"), "{lines}");
            assert!(!lines.contains("feed it"), "{lines}");
        }
        let lines = store_error_lines(&LearningError::NoStateDir).join("\n");
        assert!(lines.contains("learn status` names the cause"), "{lines}");
        assert!(!lines.contains("feed it"), "{lines}");
    }

    #[test]
    fn maturity_shows_ladder_and_marks_current() {
        let out = run(Command::Maturity, &app());
        let b = body(&out);
        assert!(b.contains("L0"));
        assert!(b.contains("L9"));
        assert!(b.contains('▶'), "current level should be marked");
        assert!(out.title.contains("L9"));
    }

    #[test]
    fn every_command_runs_without_panicking() {
        let a = app();
        for c in Command::all() {
            let out = run(c, &a);
            assert_ne!(out.title.len(), 0);
        }
    }
}
