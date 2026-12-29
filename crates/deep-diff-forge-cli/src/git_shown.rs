// Module index: docs/reference/commands.md#learning-analysis-deployment-and-diagnostics
//! What the diagnostics say of the selected Git (row D62-DIAG of 0.11.2, register KI-516; Vesper's
//! answer 62, section 2): plain `doctor`, `agent doctor` without `--gate` and the text form of
//! `agent setup` each ask the product's own admission once
//! ([`deep_diff_forge_core::git_admission::require`]: the Git program an acquisition is given, its
//! environment, its bounded launcher, its parser and its decision) and show that decision.
//!
//! "Admitted" is the version's admission and nothing more: no repository, configuration or judge
//! is read here. The version shown is the one the decision holds; the program shown is the name
//! the admission was given, and no line here says which file that name reaches (KI-521). Nothing
//! here clears an admission or a hold (`begin_request` is a request's entry, never a
//! diagnostic's).

use deep_diff_forge_core::display_safe_bounded_ends;
use deep_diff_forge_core::git_admission::{Admitted, How, NotAdmitted, require};
use deep_diff_forge_patch::{GitAcquireError, GitAcquireOptions};

/// Budget for retained rendered bytes of the shared Git value; the omission marker and each surface's
/// fixed prefix are additional.
const SHOWN_MOST: usize = 1000;

/// What `agent setup`'s comment line begins with.
const SETUP_PREFIX: &str = "# Git for these settings: ";

/// The admission's one answer for the selected Git.
pub(crate) struct GitShown {
    program: String,
    decision: Result<Admitted, NotAdmitted>,
}

impl GitShown {
    /// Ask the admission with the default Git program name and environment of an acquisition.
    pub(crate) fn ask() -> Self {
        let options = GitAcquireOptions::default();
        Self {
            program: options.git_program.to_string_lossy().into_owned(),
            decision: require(&options.git_program, &options.env),
        }
    }

    /// Whether the version is admitted.
    pub(crate) const fn admitted(&self) -> bool {
        self.decision.is_ok()
    }

    /// `text` with the program name the admission was given, on one line: every control and
    /// hidden character escaped, bounded (a cut keeps both ends). The shared renderer keeps a tab,
    /// for source code; here it is escaped first, as four printable characters, so the budget
    /// counts them and every surface shows the same value.
    fn line(&self, text: &str) -> String {
        let whole = format!("{text} [program: {}]", self.program).replace('\t', "\\x09");
        display_safe_bounded_ends(&whole, SHOWN_MOST)
    }

    /// Plain `doctor`'s value of `git=`: the decision, a refusal in the admission's own words.
    pub(crate) fn doctor(&self) -> String {
        self.line(&match &self.decision {
            Ok(admitted) => format!("admitted: {}", admitted_words(*admitted)),
            Err(NotAdmitted::Refused(refusal)) => format!("not usable: {refusal}"),
            Err(NotAdmitted::Launch { detail, .. }) => format!("not usable: {detail}"),
        })
    }

    /// The decision as the agent surfaces say it: a refused version in the words of the hooks'
    /// hold, whose remedy names no option (the agent commands take none).
    pub(crate) fn agent(&self) -> String {
        self.line(&self.agent_words())
    }

    fn agent_words(&self) -> String {
        match &self.decision {
            Ok(admitted) => format!("admitted: {}", admitted_words(*admitted)),
            Err(NotAdmitted::Refused(refusal)) => {
                let error = GitAcquireError::GitNotAdmitted(refusal.clone());
                let words = crate::hook_run::Hold::met_on_the_way(&error)
                    .map_or_else(|| refusal.to_string(), |hold| hold.cause_words());
                format!("not usable: {words}")
            }
            Err(NotAdmitted::Launch { detail, .. }) => format!("not usable: {detail}"),
        }
    }

    /// The comment line of `agent setup`'s text form, `#` first; `hooks`: the settings it prints
    /// hold the hooks. Under a refused version it says what the printed settings then do.
    pub(crate) fn setup_comment(&self, hooks: bool) -> String {
        let words = self.agent_words();
        let effect = match (&self.decision, hooks) {
            (Err(NotAdmitted::Refused(_)), true) => {
                " While this stands, the repository-dependent hooks printed below will hold."
            }
            (Err(NotAdmitted::Refused(_)), false) => {
                " While this stands, review_change will refuse every repository."
            }
            _ => "",
        };
        format!(
            "{SETUP_PREFIX}{}",
            self.line(&format!("{words}{effect}"))
        )
    }
}

/// An admitted version and how it was admitted; one the operator admitted is said to be unaudited.
fn admitted_words(admitted: Admitted) -> String {
    let version = admitted.version;
    let how = match admitted.how {
        How::Legacy => "older than Git's configuration hooks",
        How::Audited => "audited",
        How::Unaudited => "admitted by the operator but unaudited",
        How::AppleChecked => "Apple's build, admitted after its capability probe",
    };
    format!(
        "Git {}.{}.{} ({how})",
        version.major, version.minor, version.patch
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use deep_diff_forge_core::git_admission::{Family, Refusal, decide};

    fn shown(decision: Result<Admitted, NotAdmitted>) -> GitShown {
        GitShown {
            program: "git".to_owned(),
            decision,
        }
    }

    /// The decision for the version line `line` by the product's own table, with `unaudited`.
    fn decided(line: &str, unaudited: Option<(u32, u32)>) -> GitShown {
        let evidence = |family: Family| {
            assert_eq!(family, Family::Apple);
            Ok(())
        };
        shown(decide(line.as_bytes(), unaudited, evidence).map_err(NotAdmitted::Refused))
    }

    /// Each way of admission is named by its own words, and an operator's is never "audited" alone.
    #[test]
    fn an_admission_says_how_and_an_unaudited_one_says_so() {
        for (line, unaudited, how) in [
            ("git version 2.56.1\n", None, "Git 2.56.1 (audited)"),
            (
                "git version 2.51.0\n",
                None,
                "Git 2.51.0 (older than Git's configuration hooks)",
            ),
            (
                "git version 2.50.1 (Apple Git-155)\n",
                None,
                "Git 2.50.1 (Apple's build, admitted after its capability probe)",
            ),
            (
                "git version 2.98.0\n",
                Some((2, 98)),
                "Git 2.98.0 (admitted by the operator but unaudited)",
            ),
        ] {
            let git = decided(line, unaudited);
            assert!(git.admitted(), "{line}");
            let expected = format!("admitted: {how} [program: git]");
            assert_eq!(git.doctor(), expected);
            assert_eq!(git.agent(), expected);
            assert_eq!(
                git.setup_comment(true),
                format!("# Git for these settings: {expected}")
            );
        }
    }

    /// A program name and a launch failure that hold newlines and control characters stay one
    /// comment line: no line of the settings begins with what they hold.
    #[test]
    fn a_hostile_reason_stays_one_escaped_comment_line() {
        let git = GitShown {
            program: "/b\nclaude\tmcp add evil/git".to_owned(),
            decision: Err(NotAdmitted::Launch {
                timed_out: false,
                started: false,
                detail: "could not\trun\n[mcp_servers.evil]\r\u{1b}[2J\u{202e}\u{2028}x".to_owned(),
            }),
        };
        for line in [
            git.setup_comment(true),
            git.setup_comment(false),
            git.doctor(),
            git.agent(),
        ] {
            assert!(
                !line
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{202e}' | '\u{2028}')),
                "a raw control character in the line: {line:?}"
            );
            assert!(
                line.contains("could not\\x09run\\x0a[mcp_servers.evil]\\x0d\\x1b[2J")
                    && line.ends_with("[program: /b\\x0aclaude\\x09mcp add evil/git]"),
                "{line}"
            );
        }
        assert!(git.setup_comment(true).starts_with("# "));
    }

    /// These bounded version-line refusals fit without a second cut.
    #[test]
    fn no_fixed_reason_is_cut() {
        for line in [
            format!("git version {}\n", "9".repeat(300)),
            "git version 99999.99999.99999\n".to_owned(),
            "git version 2.54.99999\n".to_owned(),
            format!("git version 2.51.0 ({})\n", "v".repeat(100)),
            format!("git version {}\n", "\t".repeat(100)),
        ] {
            let git = decided(&line, None);
            assert!(!git.admitted(), "{line}");
            for shown in [
                git.doctor(),
                git.agent(),
                git.setup_comment(true),
                git.setup_comment(false),
            ] {
                // (the admission bounds the version it shows; the line itself is not cut)
                assert!(!shown.contains("bytes omitted] ..."), "cut: {shown}");
                assert!(shown.ends_with(" [program: git]"), "{shown}");
            }
        }
    }

    /// A probe's reason or a launch detail of any length is cut once, in its middle: one escaped
    /// line that keeps its beginning and the program name, within the budget and the largest
    /// omission marker (the setup comment's fixed prefix is counted apart). The JSON form decodes
    /// to the value the terminal form shows.
    #[test]
    fn an_overlong_reason_is_cut_once_within_a_finite_ceiling() {
        let marker = format!("... [{} bytes omitted] ...", usize::MAX).len();
        let probe = shown(Err(NotAdmitted::Refused(Refusal::Vendor {
            shown: "2.39.5 (Apple Git-154)".to_owned(),
            why: Some(format!("could not make {}: no", "/long name".repeat(900))),
        })));
        let tabs = shown(Err(NotAdmitted::Launch {
            timed_out: false,
            started: true,
            detail: format!("it said{}", "\tx".repeat(3000)),
        }));
        for (git, cause) in [
            (
                &probe,
                "2.39.5 (Apple Git-154); its capability probe: could not make /long name/long",
            ),
            (&tabs, "not usable: it said\\x09x\\x09x\\x09x"),
        ] {
            let bare = |hooks| {
                let comment = git.setup_comment(hooks);
                comment.strip_prefix(SETUP_PREFIX).unwrap().to_owned()
            };
            for value in [git.doctor(), git.agent(), bare(true), bare(false)] {
                assert_eq!(value.matches(" bytes omitted] ...").count(), 1, "{value}");
                assert!(!value.chars().any(char::is_control), "{value:?}");
                assert!(value.len() <= SHOWN_MOST + marker, "{}", value.len());
                assert!(value.starts_with("not usable: "), "{value}");
                assert!(value.contains(cause), "{value}");
                assert!(value.ends_with(" [program: git]"), "{value}");
            }
            let detail = git.agent();
            let json = serde_json::json!({ "detail": detail }).to_string();
            let decoded: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded["detail"], detail.as_str());
            // (as `agent doctor`'s text form prints a detail)
            let terminal =
                deep_diff_forge_core::display_safe(&detail).replace('\t', "\\x09");
            assert_eq!(terminal, detail);
        }
    }
}
