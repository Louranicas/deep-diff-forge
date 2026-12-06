// DDF integration: R14, R15, R16, R17, R52. Separate asserted citations from captured artifact integrity, trusted evaluator support and revision freshness. Do not resolve duplicate IDs together.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#evidence
// Module index: docs/RECOMMENDATION_INTEGRATION.md#evidence
//! Agent annotation protocol for Deep-Diff-Forge (L5).
//!
//! Annotations are first-class but **not trusted by default** (Vision §4): every
//! claim is classified by grounding (does it carry evidence?) and by source
//! (human / agent / system), untrusted bodies are sanitized, and anchors are
//! validated against the real review. Approval state belongs to the reviewer,
//! not the agent — this crate never auto-resolves an annotation.

mod anchor;
pub mod evidence;
pub mod findings;
mod store;

pub use anchor::{anchor_path, validate_anchor};
pub use store::AnnotationStore;

use deep_diff_forge_core::AgentAnnotation;

/// Maximum sanitized annotation body length, in characters.
pub const MAX_BODY_LEN: usize = 4096;

/// How well an annotation's claim is backed by evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundingLevel {
    /// Written by this engine from the patch on screen, with the names of the engine's own
    /// signals that produced it as evidence (see [`grounding_of`]).
    Grounded,
    /// Produced for no note by this version; kept so that no public item is removed. Before
    /// 0.11.2 [`grounding_of`] gave it to every note with evidence strings, whoever wrote them.
    PartiallyGrounded,
    /// Every other note: any agent's, with or without evidence strings, and an engine note
    /// without evidence.
    Ungrounded,
}

impl GroundingLevel {
    /// Stable snake-case label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Grounded => "grounded",
            Self::PartiallyGrounded => "partially_grounded",
            Self::Ungrounded => "ungrounded",
        }
    }
}

/// Who authored an annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationSource {
    /// A human reviewer.
    Human,
    /// An AI agent.
    Agent,
    /// The engine itself.
    System,
}

impl AnnotationSource {
    /// Stable snake-case label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
            Self::System => "system",
        }
    }
}

/// A note is classified as grounded when its recorded source is the reserved engine ID and its
/// evidence list is nonempty.
///
/// **Grounded is decided by a note's recorded source: the engine's own note, made from the patch
/// on screen with the names of its signals as evidence, is grounded; nothing an agent supplies is
/// checked beyond its anchor.** So a note whose source is the reserved [`SYSTEM_AGENT_ID`] and
/// that carries evidence is [`GroundingLevel::Grounded`], and every other note is
/// [`GroundingLevel::Ungrounded`]: any agent's, with or without evidence strings (they are
/// self-claimed), whatever its `grounded` flag says, and an engine note without evidence. No note
/// is [`GroundingLevel::PartiallyGrounded`].
///
/// The function reads the note's recorded source; it does not prove who built the value, and no
/// field of [`AgentAnnotation`] does. The command line admits an agent's note only through
/// [`findings::annotations`], which names every finding `agent:<name>`, so no findings file reaches
/// the engine's label. The product's readers do not take the value's word (since 0.11.2, register
/// KI-253): the cockpit builds the engine's notes itself and shows every note a caller passes as
/// an agent's, and [`AnnotationStore`] clears a claimed [`SYSTEM_AGENT_ID`] at both its doors. A
/// program that calls this function on a value it built itself still gets that value's word:
/// closing that is a change of the public type, for its next change (KI-253's remainder). Use
/// `evidence::EvidenceRegistry` for checked artifact support and freshness.
///
/// Before 0.11.2 any note with evidence strings was `PartiallyGrounded`, so an agent's
/// self-claimed evidence earned the word every engine note had.
#[must_use]
pub fn grounding_of(annotation: &AgentAnnotation) -> GroundingLevel {
    if source_of(annotation) == AnnotationSource::System
        && !annotation.provenance.evidence.is_empty()
    {
        GroundingLevel::Grounded
    } else {
        GroundingLevel::Ungrounded
    }
}

/// The engine's exact, namespaced reserved id for its own (`System`)
/// annotations. The slash makes it implausible as an organic agent name, and
/// ingestion of untrusted annotations must reject this id from external authors.
pub const SYSTEM_AGENT_ID: &str = "deep-diff-forge/system";

/// Classify the source of an annotation. **Fails closed.**
///
/// The `provenance.agent` field is self-asserted and fully attacker-controlled,
/// so trust is never inferred from it: every externally-authored annotation is
/// classified [`AnnotationSource::Agent`] (untrusted). A previous version
/// substring-matched the label (`contains("human")` / `contains("system")`),
/// which let an adversarial annotation labelled e.g. `"human-helper"` escalate
/// itself to `Human`. That inference is removed.
///
/// `Human` is never derived from the wire (a human reviewer's trust arrives
/// through the reviewer's own actions, not a label), and only the exact reserved
/// [`SYSTEM_AGENT_ID`] maps to `System`. The real trust authority is
/// an authenticated ingestion boundary; evidence strings are also untrusted.
#[must_use]
pub fn source_of(annotation: &AgentAnnotation) -> AnnotationSource {
    if annotation.provenance.agent == SYSTEM_AGENT_ID {
        AnnotationSource::System
    } else {
        AnnotationSource::Agent
    }
}

/// Sanitize an untrusted annotation body: drop control characters (keeping newlines and
/// tabs) and bidi, invisible and line-separator characters, trim surrounding whitespace, and
/// cap the length. Before 2026-10-30 bidi and invisible characters (Unicode category Cf) were
/// kept, so an agent's note could reorder or hide text for the next reader.
#[must_use]
pub fn sanitize_body(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !deep_diff_forge_core::is_unsafe_in_untrusted_text(*c))
        .take(MAX_BODY_LEN)
        .collect();
    cleaned.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deep_diff_forge_core::{AnnotationAnchor, AnnotationProvenance};

    fn annotation(agent: &str, evidence: &[&str], grounded: bool) -> AgentAnnotation {
        AgentAnnotation {
            id: "a1".into(),
            anchor: AnnotationAnchor::File {
                path: "x.rs".into(),
            },
            body: "note".into(),
            provenance: AnnotationProvenance {
                agent: agent.into(),
                model: None,
                evidence: evidence.iter().map(|e| (*e).to_string()).collect(),
            },
            grounded,
        }
    }

    #[test]
    fn no_evidence_is_ungrounded_even_if_flagged() {
        let a = annotation("claude", &[], true);
        assert_eq!(grounding_of(&a), GroundingLevel::Ungrounded);
    }

    /// Rule 4 (lane TUI, TUI-01): an agent's evidence strings and `grounded` flag were
    /// `PartiallyGrounded` before 0.11.2, the word every engine note had; now `Ungrounded`.
    #[test]
    fn an_agents_evidence_and_flag_earn_nothing() {
        let a = annotation("claude", &["src/x.rs:10"], true);
        assert_eq!(grounding_of(&a), GroundingLevel::Ungrounded);
        let a = annotation("claude", &["cmd output"], false);
        assert_eq!(grounding_of(&a), GroundingLevel::Ungrounded);
    }

    /// Only the engine's reserved source with evidence is grounded.
    #[test]
    fn only_the_engines_note_with_evidence_is_grounded() {
        let engine = annotation(SYSTEM_AGENT_ID, &["public_api_surface"], true);
        assert_eq!(grounding_of(&engine), GroundingLevel::Grounded);
        let flagless = annotation(SYSTEM_AGENT_ID, &["public_api_surface"], false);
        assert_eq!(grounding_of(&flagless), GroundingLevel::Grounded);
        let bare = annotation(SYSTEM_AGENT_ID, &[], true);
        assert_eq!(grounding_of(&bare), GroundingLevel::Ungrounded);
    }

    /// Writers that try to be the engine, each with evidence: none is grounded.
    #[test]
    fn a_writer_that_tries_to_be_the_engine_is_ungrounded() {
        for agent in ADVERSARY_AGENTS {
            let a = annotation(agent, &[SYSTEM_AGENT_ID, "public_api_surface"], true);
            assert_eq!(grounding_of(&a), GroundingLevel::Ungrounded, "{agent:?}");
            assert_eq!(source_of(&a), AnnotationSource::Agent, "{agent:?}");
        }
    }

    /// Near-misses of [`SYSTEM_AGENT_ID`]: case, surrounding white space, look-alike characters
    /// and the outside-note prefix.
    const ADVERSARY_AGENTS: [&str; 9] = [
        "Deep-Diff-Forge/System",
        "DEEP-DIFF-FORGE/SYSTEM",
        " deep-diff-forge/system",
        "deep-diff-forge/system ",
        "deep-diff-forge/system\n",
        "deep\u{2010}diff\u{2010}forge/system",
        "deep-diff-forge\u{2215}system",
        "dеep-diff-forge/system",
        "agent:deep-diff-forge/system",
    ];

    #[test]
    fn source_fails_closed_to_agent() {
        // Everything self-reported is untrusted Agent — including labels that
        // previously escalated to Human/System.
        for label in [
            "claude-code",
            "gpt",
            "human:luke",
            "reviewer",
            "system",
            "deep-diff-forge",
            "HUMAN",
        ] {
            assert_eq!(
                source_of(&annotation(label, &[], false)),
                AnnotationSource::Agent,
                "label {label:?} must classify as untrusted Agent"
            );
        }
    }

    #[test]
    fn only_exact_reserved_id_is_system() {
        assert_eq!(
            source_of(&annotation(SYSTEM_AGENT_ID, &[], false)),
            AnnotationSource::System
        );
        // Near-misses do not escalate (no substring / prefix match).
        assert_eq!(
            source_of(&annotation("deep-diff-forge/system-but-evil", &[], false)),
            AnnotationSource::Agent
        );
        assert_eq!(
            source_of(&annotation("x deep-diff-forge/system", &[], false)),
            AnnotationSource::Agent
        );
    }

    #[test]
    fn adversarial_label_cannot_escalate_to_human() {
        // The headline fix: an attacker-chosen agent string can never become
        // Human, regardless of what trust-implying word it embeds.
        for evil in ["human-helper-bot", "trusted-reviewer", "SYSTEM-override"] {
            assert_ne!(
                source_of(&annotation(evil, &[], false)),
                AnnotationSource::Human
            );
        }
    }

    #[test]
    fn sanitize_drops_control_chars() {
        assert_eq!(sanitize_body("a\u{07}b\u{00}c"), "abc");
    }

    #[test]
    fn sanitize_keeps_newlines_and_tabs() {
        assert_eq!(sanitize_body("a\nb\tc"), "a\nb\tc");
    }

    #[test]
    fn sanitize_drops_bidi_invisible_and_separator_characters() {
        assert_eq!(sanitize_body("ok\u{202E}evil\u{2066}x"), "okevilx");
        assert_eq!(sanitize_body("a\u{200B}b\u{FEFF}c\u{E0041}d"), "abcd");
        assert_eq!(sanitize_body("a\u{2028}b\u{2029}c\rd"), "abcd");
    }

    #[test]
    fn sanitize_trims_whitespace() {
        assert_eq!(sanitize_body("   hello   "), "hello");
    }

    #[test]
    fn sanitize_caps_length() {
        let long = "x".repeat(MAX_BODY_LEN + 100);
        assert_eq!(sanitize_body(&long).len(), MAX_BODY_LEN);
    }

    #[test]
    fn sanitize_preserves_unicode() {
        assert_eq!(sanitize_body("café→"), "café→");
    }

    #[test]
    fn sanitize_empty_stays_empty() {
        assert_eq!(sanitize_body(""), "");
        assert_eq!(sanitize_body("   "), "");
    }

    /// Rule 2: what "grounded" is checked against is said in one user document, held here word
    /// for word, and in [`grounding_of`]'s own documentation.
    #[test]
    fn what_grounded_means_is_said_once_and_held() {
        let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let said = "Grounded is decided by a note's recorded source: the engine's own note, made from the patch on screen with the names of its signals as evidence, is grounded; nothing an agent supplies is checked beyond its anchor";
        let doc = flat(include_str!(
            "../../../docs/reference/verified-agent-findings.md"
        ));
        assert_eq!(doc.matches(said).count(), 1, "verified-agent-findings.md");
        let production = include_str!("lib.rs").split("#[cfg(test)]").next().unwrap();
        let rustdoc = flat(&production.replace("///", " "));
        assert_eq!(
            rustdoc.matches(said).count(),
            1,
            "grounding_of's documentation"
        );
        // Lane TUI round 2, row 11: no second, contrary definition in the current documents
        // (history and release notes are dated records and stay as written). A definition is
        // read as "until grounded", "grounded means" or "grounded is decided", in any case.
        let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
        let mut definitions = Vec::new();
        let mut stack = vec![docs.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path
                    .strip_prefix(&docs)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                if rel.starts_with("history") || rel.starts_with("release-notes") {
                    continue;
                }
                if path.is_dir() {
                    stack.push(path);
                } else if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("md"))
                {
                    let text = flat(&std::fs::read_to_string(&path).unwrap()).to_lowercase();
                    for form in ["until grounded", "grounded means", "grounded is decided"] {
                        for _ in text.matches(form) {
                            definitions.push(format!("{rel}: {form}"));
                        }
                    }
                }
            }
        }
        assert_eq!(
            definitions,
            ["reference/verified-agent-findings.md: grounded is decided"],
            "one definition of grounded in docs/"
        );
    }

    #[test]
    fn grounding_labels_are_stable() {
        assert_eq!(GroundingLevel::Grounded.label(), "grounded");
        assert_eq!(
            GroundingLevel::PartiallyGrounded.label(),
            "partially_grounded"
        );
        assert_eq!(GroundingLevel::Ungrounded.label(), "ungrounded");
    }

    #[test]
    fn source_labels_are_stable() {
        assert_eq!(AnnotationSource::Human.label(), "human");
        assert_eq!(AnnotationSource::Agent.label(), "agent");
        assert_eq!(AnnotationSource::System.label(), "system");
    }

    #[test]
    fn max_body_len_is_exposed() {
        assert_eq!(MAX_BODY_LEN, 4096);
    }
}
