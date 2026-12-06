// DDF integration: R14, R15, R16, R17, R52. Separate asserted citations from captured artifact integrity, trusted evaluator support and revision freshness. Do not resolve duplicate IDs together.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#evidence
// Module index: docs/RECOMMENDATION_INTEGRATION.md#evidence
use crate::{AnnotationSource, GroundingLevel, SYSTEM_AGENT_ID, grounding_of, source_of};
use deep_diff_forge_core::AgentAnnotation;

/// An in-memory collection of annotations with reviewer-owned resolution state.
///
/// Resolution is explicit: the store never auto-resolves an annotation, and
/// only the caller (a human reviewer, in practice) marks one resolved.
#[derive(Debug, Default, Clone)]
pub struct AnnotationStore {
    annotations: Vec<AgentAnnotation>,
    resolved: Vec<String>,
}

impl AnnotationStore {
    /// Create an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an annotation. Since 0.11.2 (register KI-253) no note in a store is the engine's: a
    /// note that claims the engine's reserved id ([`SYSTEM_AGENT_ID`]) has it cleared, as
    /// [`add_untrusted`][Self::add_untrusted] does, because [`crate::grounding_of`] classifies a
    /// note by its recorded source and nothing in the value proves who built it (no product code
    /// stored the engine's notes here). The body and the `grounded` flag are kept as given;
    /// [`add_untrusted`][Self::add_untrusted] also cleans the body and clears the flag.
    /// Returns false for an empty or duplicate ID; existing resolution is preserved.
    pub fn add(&mut self, mut annotation: AgentAnnotation) -> bool {
        if annotation.id.is_empty() || self.annotations.iter().any(|a| a.id == annotation.id) {
            return false;
        }
        if annotation.provenance.agent == SYSTEM_AGENT_ID {
            annotation.provenance.agent = String::new();
        }
        self.annotations.push(annotation);
        true
    }

    /// Add an annotation from an **untrusted external source** (file, wire,
    /// agent output), enforcing the [`SYSTEM_AGENT_ID`] trust boundary.
    ///
    /// If the annotation claims to be the engine itself (`provenance.agent ==
    /// SYSTEM_AGENT_ID`), that claim is silently downgraded to an empty agent
    /// id so it can never masquerade as `AnnotationSource::System`. Bodies are
    /// sanitized and self-asserted grounding is cleared. Duplicate IDs are rejected.
    pub fn add_untrusted(&mut self, mut annotation: AgentAnnotation) -> bool {
        if annotation.provenance.agent == SYSTEM_AGENT_ID {
            annotation.provenance.agent = String::new();
        }
        annotation.grounded = false;
        annotation.body = crate::sanitize_body(&annotation.body);
        self.add(annotation)
    }

    /// Number of annotations.
    #[must_use]
    pub fn len(&self) -> usize {
        self.annotations.len()
    }

    /// Whether the store has no annotations.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.annotations.is_empty()
    }

    /// All annotations in insertion order.
    #[must_use]
    pub fn list(&self) -> &[AgentAnnotation] {
        &self.annotations
    }

    /// Mark an annotation resolved. Returns `true` if it was found and newly
    /// resolved, `false` if unknown or already resolved.
    pub fn resolve(&mut self, id: &str) -> bool {
        let known = self.annotations.iter().any(|a| a.id == id);
        if !known || self.is_resolved(id) {
            return false;
        }
        self.resolved.push(id.to_string());
        true
    }

    /// Whether an annotation id is resolved.
    #[must_use]
    pub fn is_resolved(&self, id: &str) -> bool {
        self.resolved.iter().any(|r| r == id)
    }

    /// Annotations not yet resolved.
    #[must_use]
    pub fn unresolved(&self) -> Vec<&AgentAnnotation> {
        self.annotations
            .iter()
            .filter(|a| !self.is_resolved(&a.id))
            .collect()
    }

    /// Annotations at a given grounding level.
    #[must_use]
    pub fn by_grounding(&self, level: GroundingLevel) -> Vec<&AgentAnnotation> {
        self.annotations
            .iter()
            .filter(|a| grounding_of(a) == level)
            .collect()
    }

    /// Annotations from a given source.
    #[must_use]
    pub fn by_source(&self, source: AnnotationSource) -> Vec<&AgentAnnotation> {
        self.annotations
            .iter()
            .filter(|a| source_of(a) == source)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deep_diff_forge_core::{AnnotationAnchor, AnnotationProvenance};

    fn ann(id: &str, agent: &str, evidence: &[&str], grounded: bool) -> AgentAnnotation {
        AgentAnnotation {
            id: id.into(),
            anchor: AnnotationAnchor::File {
                path: "x.rs".into(),
            },
            body: "b".into(),
            provenance: AnnotationProvenance {
                agent: agent.into(),
                model: None,
                evidence: evidence.iter().map(|e| (*e).to_string()).collect(),
            },
            grounded,
        }
    }

    #[test]
    fn a_store_is_empty_until_an_annotation_is_added() {
        let mut store = AnnotationStore::new();
        assert!(store.is_empty());
        assert!(store.add(ann("a", "agent", &[], false)));
        assert!(!store.is_empty());
    }

    #[test]
    fn new_store_is_empty() {
        let s = AnnotationStore::new();
        assert_eq!(s.len(), 0);
        assert_eq!(s.len(), 0);
    }

    #[test]
    fn add_increases_len() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &[], false));
        assert_eq!(s.len(), 1);
        assert_ne!(s.len(), 0);
    }

    #[test]
    fn list_returns_in_insertion_order() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &[], false));
        s.add(ann("b", "claude", &[], false));
        let ids: Vec<&str> = s.list().iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"]);
    }

    #[test]
    fn resolve_marks_known_annotation() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &[], false));
        assert!(s.resolve("a"));
        assert!(s.is_resolved("a"));
    }

    #[test]
    fn resolve_unknown_is_false() {
        let mut s = AnnotationStore::new();
        assert!(!s.resolve("nope"));
    }

    #[test]
    fn double_resolve_is_false_second_time() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &[], false));
        assert!(s.resolve("a"));
        assert!(!s.resolve("a"));
    }

    #[test]
    fn unresolved_excludes_resolved() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &[], false));
        s.add(ann("b", "claude", &[], false));
        s.resolve("a");
        let ids: Vec<&str> = s.unresolved().iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["b"]);
    }

    #[test]
    fn store_does_not_auto_resolve() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &["e"], true));
        assert!(!s.is_resolved("a"));
        assert_eq!(s.unresolved().len(), 1);
    }

    /// Rule 4 (lane TUI, TUI-01): before 0.11.2 an agent's note with evidence was the one
    /// `PartiallyGrounded` here; no note is `PartiallyGrounded` now. KI-253: a note that claims
    /// the engine's id is not the engine's once stored, so no stored note is `Grounded` either
    /// (on the tip before this, a forged note was counted grounded).
    #[test]
    fn by_grounding_filters_grounded() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &["e"], true));
        s.add(ann("b", "claude", &[], true));
        s.add(ann(
            "c",
            crate::SYSTEM_AGENT_ID,
            &["public_api_surface"],
            true,
        ));
        assert_eq!(s.by_grounding(GroundingLevel::Grounded).len(), 0);
        assert_eq!(s.by_grounding(GroundingLevel::PartiallyGrounded).len(), 0);
        assert_eq!(s.by_grounding(GroundingLevel::Ungrounded).len(), 3);
    }

    #[test]
    fn by_grounding_filters_ungrounded() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &["e"], true));
        s.add(ann("b", "claude", &[], true));
        s.add(ann(
            "c",
            crate::SYSTEM_AGENT_ID,
            &["public_api_surface"],
            true,
        ));
        let ungrounded: Vec<&str> = s
            .by_grounding(GroundingLevel::Ungrounded)
            .iter()
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(ungrounded, ["a", "b", "c"]);
    }

    /// An outside note that claims the engine's id, with evidence, is ungrounded once stored.
    #[test]
    fn an_untrusted_note_claiming_the_engine_is_ungrounded() {
        let mut s = AnnotationStore::new();
        s.add_untrusted(ann(
            "a",
            crate::SYSTEM_AGENT_ID,
            &["public_api_surface"],
            true,
        ));
        assert_eq!(s.by_grounding(GroundingLevel::Ungrounded).len(), 1);
        assert_eq!(s.by_grounding(GroundingLevel::Grounded).len(), 0);
    }

    /// KI-253: `add` clears a claimed engine id as `add_untrusted` does: no stored note is the
    /// engine's, whichever door it came through.
    #[test]
    fn no_door_of_the_store_keeps_the_engines_id() {
        let mut s = AnnotationStore::new();
        s.add(ann(
            "a",
            crate::SYSTEM_AGENT_ID,
            &["public_api_surface"],
            true,
        ));
        s.add_untrusted(ann(
            "b",
            crate::SYSTEM_AGENT_ID,
            &["public_api_surface"],
            true,
        ));
        s.add(ann("c", "claude", &[], false));
        assert_eq!(s.by_source(AnnotationSource::System).len(), 0);
        assert_eq!(s.by_source(AnnotationSource::Agent).len(), 3);
        assert_eq!(s.by_grounding(GroundingLevel::Grounded).len(), 0);
        assert_eq!(s.list()[0].provenance.agent, "");
    }

    #[test]
    fn by_source_self_asserted_labels_are_all_agent() {
        // Fail-closed: "human"/"human:reviewer" no longer escalate; all untrusted.
        let mut s = AnnotationStore::new();
        s.add(ann("a", "human", &[], false));
        s.add(ann("b", "human:reviewer", &[], false));
        s.add(ann("c", "claude", &[], false));
        assert_eq!(s.by_source(AnnotationSource::Agent).len(), 3);
        assert_eq!(s.by_source(AnnotationSource::Human).len(), 0);
    }

    #[test]
    fn store_is_cloneable() {
        let mut s = AnnotationStore::new();
        s.add(ann("a", "claude", &[], false));
        let c = s.clone();
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn empty_store_filters_are_empty() {
        let s = AnnotationStore::new();
        assert_eq!(s.by_grounding(GroundingLevel::PartiallyGrounded).len(), 0);
        assert_eq!(s.by_source(AnnotationSource::Agent).len(), 0);
        assert_eq!(s.unresolved().len(), 0);
    }

    #[test]
    fn resolve_one_of_many() {
        let mut s = AnnotationStore::new();
        for id in ["a", "b", "c"] {
            s.add(ann(id, "claude", &[], false));
        }
        s.resolve("b");
        assert!(s.is_resolved("b"));
        assert!(!s.is_resolved("a"));
        assert_eq!(s.unresolved().len(), 2);
    }

    #[test]
    fn add_untrusted_downgrades_system_agent_id_to_agent() {
        // An external annotation claiming SYSTEM_AGENT_ID must not be classified
        // as System — the boundary enforces the invariant before ingestion.
        let mut s = AnnotationStore::new();
        s.add_untrusted(ann("a", crate::SYSTEM_AGENT_ID, &[], false));
        // Must NOT appear as System.
        assert_eq!(s.by_source(AnnotationSource::System).len(), 0);
        // The annotation is still stored (it is Agent-classified), not silently dropped.
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn add_untrusted_accepts_normal_agent_annotations_unchanged() {
        let mut s = AnnotationStore::new();
        s.add_untrusted(ann("b", "some-agent", &["e"], true));
        assert_eq!(s.len(), 1);
        assert_eq!(s.by_source(AnnotationSource::Agent).len(), 1);
    }
}

#[cfg(test)]
mod identity_regressions {
    use super::*;
    use deep_diff_forge_core::{AnnotationAnchor, AnnotationProvenance};
    #[test]
    fn duplicates_cannot_alias_or_inherit_resolution() {
        let mut store = AnnotationStore::new();
        let annotation = AgentAnnotation {
            id: "same".into(),
            anchor: AnnotationAnchor::File { path: "x".into() },
            body: "\u{1b}[31m claim".into(),
            provenance: AnnotationProvenance {
                agent: SYSTEM_AGENT_ID.into(),
                model: None,
                evidence: vec!["fabricated".into()],
            },
            grounded: true,
        };
        assert!(store.add_untrusted(annotation.clone()));
        assert_eq!(store.list()[0].provenance.agent, "");
        assert!(!store.list()[0].grounded);
        assert!(!store.list()[0].body.contains('\u{1b}'));
        assert!(store.resolve("same"));
        assert!(!store.add(annotation));
        assert_eq!(store.len(), 1);
        assert!(store.is_resolved("same"));
    }
}
