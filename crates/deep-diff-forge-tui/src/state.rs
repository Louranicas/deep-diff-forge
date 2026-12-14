// DDF review route: DDF-R33. Status and remaining work are recorded in the linked ledger; this comment does not claim delivery.
// Design/status: docs/RECOMMENDATION_INTEGRATION.md#remaining-module-routes
// Module index: docs/RECOMMENDATION_INTEGRATION.md#remaining-module-routes
use crate::command::{self, Command, CommandOutput};
use crate::theme::ThemeKind;
use deep_diff_forge_agent::anchor_path;
use deep_diff_forge_core::{AgentAnnotation, AnnotationAnchor, HunkId, ReviewFile};
use deep_diff_forge_graph::{RankedFile, rank};
use std::collections::HashMap;

/// A semantic UI action, decoupled from any specific key binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEvent {
    /// Quit the review.
    Quit,
    /// Select the next (lower-ranked) file.
    Next,
    /// Select the previous (higher-ranked) file.
    Prev,
    /// Toggle the diff layout (inline ↔ side-by-side).
    ToggleLayout,
    /// Scroll the diff view up one line.
    ScrollUp,
    /// Scroll the diff view down one line.
    ScrollDown,
    /// Jump to the first (top-ranked) file.
    Top,
    /// Jump to the last file.
    Bottom,
    /// Collapse/expand long runs of unchanged context.
    ToggleFold,
    /// Toggle wrapping for long diff rows.
    ToggleWrap,
    /// Show/hide inline agent notes.
    ToggleNotes,
    /// Cycle to the next colour theme.
    CycleTheme,
    /// Move focus to the file tree.
    FocusSidebar,
    /// Move focus to the diff pane.
    FocusDiff,
    /// Toggle the selected file's "reviewed" flag (and advance when marking it).
    ToggleViewed,
    /// Select the file at a row of the whole file tree (counted from the tree's first row,
    /// not the screen; a directory row or a row past the end is a no-op).
    SelectTreeRow(usize),
    /// Show/hide the help overlay.
    ToggleHelp,
    /// Open the command palette.
    OpenPalette,
    /// Open the selected file's diff (focus the diff pane), or confirm the current overlay
    /// selection (Enter).
    Select,
    /// Dismiss the current overlay, or quit when none is open (Esc).
    Cancel,
    /// No-op (unrecognized input).
    None,
}

/// Diff-pane layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    /// Single-column unified diff.
    Inline,
    /// Two-column old ‖ new diff.
    SideBySide,
}

impl LayoutMode {
    /// The other layout.
    #[must_use]
    pub fn toggled(self) -> Self {
        match self {
            Self::Inline => Self::SideBySide,
            Self::SideBySide => Self::Inline,
        }
    }

    /// Stable label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::SideBySide => "side-by-side",
        }
    }
}

/// Which pane currently has focus (affects only the highlighted border).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    /// The ranked file tree.
    #[default]
    Sidebar,
    /// The diff pane.
    Diff,
}

/// A modal overlay drawn over the main area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Overlay {
    /// No overlay.
    #[default]
    None,
    /// The keybinding help card.
    Help,
    /// The command palette (pick an engine capability to run).
    Palette,
    /// The result panel of the last-run command.
    Panel,
}

/// Review display toggles that affect diff rendering but not navigation.
#[derive(Debug, Clone, Copy)]
struct ViewOptions {
    fold: bool,
    wrap_lines: bool,
    show_notes: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            fold: true,
            wrap_lines: false,
            show_notes: true,
        }
    }
}

/// Review-first interactive app state.
///
/// Pure and fully testable: rendering and the terminal event loop are kept out
/// of this type. It holds the full review content (so the diff pane can render
/// hunks, syntax, and notes), the ranking (for the tree order and scores), and
/// the engine's inline annotations — all aligned by ranked order.
#[derive(Debug, Clone)]
pub struct ReviewApp {
    ranked: Vec<RankedFile>,
    content: Vec<ReviewFile>,
    annotations: Vec<AgentAnnotation>,
    /// For each path, the indices of its notes in `annotations`, in order: built once, so a
    /// frame finds a file's notes without reading every note (lane TUI, TUI-05).
    notes_by_path: HashMap<String, Vec<usize>>,
    /// The tree's directory groups (a directory and its files' ranked indices, both in rank
    /// order of first appearance), built once: the frame grouped every file again three times,
    /// scanning the groups for each file (lane TUI, TUI-05).
    groups: Vec<(String, Vec<usize>)>,
    /// Per-file "reviewed" flags, aligned to `ranked`.
    viewed: Vec<bool>,
    selected: usize,
    scroll: usize,
    layout: LayoutMode,
    theme: ThemeKind,
    focus: Focus,
    view: ViewOptions,
    overlay: Overlay,
    palette_index: usize,
    panel: CommandOutput,
    /// For each line of `panel`, the grounding level of the note it heads, if it is a heading of
    /// the `notes` panel (its colour comes from that level).
    panel_marks: Vec<Option<deep_diff_forge_agent::GroundingLevel>>,
    panel_scroll: usize,
    running: bool,
    /// This review's identity, new for every app and every clone (lane TUI-W fix round, row 3):
    /// the look-alike judgements are kept per document, by the places of its lines, which no other
    /// app's lines share while this one lives.
    document: DocumentId,
}

/// An identity for one app's review content: drawn from a counter when the app is made, and
/// drawn again for a clone (a clone's lines are other lines, at other places).
#[derive(Debug)]
pub(crate) struct DocumentId(u64);

impl DocumentId {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl Clone for DocumentId {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl ReviewApp {
    /// Build an app from review content, ranking it and aligning content to the
    /// ranked order. No annotations.
    ///
    /// Takes its content by value as a stable, ergonomic constructor (`new(vec)`
    /// / `new(Vec::new())`); ranking borrows it, so it is dropped on return.
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "public constructor takes ownership by contract; ranking only borrows"
    )]
    pub fn new(content: Vec<ReviewFile>) -> Self {
        Self::from_review(&content)
    }

    /// Build an app from parsed review files (ranked, no annotations: not even the engine's,
    /// which [`Self::from_review_with_annotations`] builds).
    #[must_use]
    pub fn from_review(files: &[ReviewFile]) -> Self {
        Self::from_ranked(files, rank(files), Vec::new())
    }

    /// Build an app from parsed review files with the engine's own notes, which the cockpit
    /// builds here ([`crate::engine_annotations`]), and `annotations`, the caller's notes.
    ///
    /// Every note a caller passes is an agent's (register KI-253): one that claims the engine's
    /// reserved id (`deep_diff_forge_agent::SYSTEM_AGENT_ID`) has it cleared, as
    /// `AnnotationStore::add_untrusted` does, so it is shown as an `agent note`, `ungrounded`,
    /// with the agent's lead-in, whatever it says about itself. Before 0.11.2 the caller vouched
    /// for each note's recorded source and a caller's note could read as the engine's
    /// (`system note · grounded`); the engine's notes were passed in by the caller too, and are
    /// now not to be passed (a passed copy is shown as an agent's note beside the engine's).
    ///
    /// Ranking determines both the tree order and the selection order; content
    /// is reordered to match so index `i` names the same file in every vector.
    /// Paths must be unique: content and notes are matched by path, so refuse a
    /// review for which [`crate::duplicate_path`] finds one.
    #[must_use]
    pub fn from_review_with_annotations(
        files: &[ReviewFile],
        annotations: Vec<AgentAnnotation>,
    ) -> Self {
        let ranked = rank(files);
        let mut notes = crate::notes::engine_annotations(files, &ranked);
        notes.extend(annotations.into_iter().map(|mut note| {
            if note.provenance.agent == deep_diff_forge_agent::SYSTEM_AGENT_ID {
                note.provenance.agent = String::new();
            }
            note
        }));
        Self::from_ranked(files, ranked, notes)
    }

    /// [`Self::from_review_with_annotations`] with the ranking of `files` already computed.
    pub(crate) fn from_ranked(
        files: &[ReviewFile],
        ranked_all: Vec<RankedFile>,
        annotations: Vec<AgentAnnotation>,
    ) -> Self {
        // Each path's first file, as the linear search this replaces found it (lane TUI,
        // TUI-05: a search per ranked file made the start quadratic in files).
        let mut by_path: HashMap<&str, &ReviewFile> = HashMap::with_capacity(files.len());
        for file in files {
            by_path.entry(file.path.as_str()).or_insert(file);
        }
        let mut ranked = Vec::with_capacity(ranked_all.len());
        let mut content = Vec::with_capacity(ranked_all.len());
        for r in ranked_all {
            if let Some(file) = by_path.get(r.path.as_str()) {
                content.push((*file).clone());
                ranked.push(r);
            }
        }
        let viewed = vec![false; ranked.len()];
        let mut notes_by_path: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, note) in annotations.iter().enumerate() {
            notes_by_path
                .entry(anchor_path(&note.anchor).to_string())
                .or_default()
                .push(i);
        }
        let groups = group_by_directory(&ranked);
        Self {
            ranked,
            content,
            annotations,
            notes_by_path,
            groups,
            viewed,
            selected: 0,
            scroll: 0,
            layout: LayoutMode::Inline,
            theme: ThemeKind::default(),
            focus: Focus::default(),
            view: ViewOptions::default(),
            overlay: Overlay::default(),
            palette_index: 0,
            panel: CommandOutput::default(),
            panel_marks: Vec::new(),
            panel_scroll: 0,
            running: true,
            document: DocumentId::new(),
        }
    }

    /// Apply a semantic event, routed by the active overlay so overlays are
    /// modal: `Quit` always quits; otherwise the open overlay (if any) consumes
    /// navigation/selection, and only the review handles events when none is up.
    pub fn handle(&mut self, event: AppEvent) {
        if event == AppEvent::Quit {
            self.running = false;
            return;
        }
        match self.overlay {
            Overlay::None => self.handle_review(event),
            Overlay::Help => self.handle_help(event),
            Overlay::Palette => self.handle_palette(event),
            Overlay::Panel => self.handle_panel(event),
        }
    }

    fn handle_review(&mut self, event: AppEvent) {
        match event {
            AppEvent::Next => self.select_next(),
            AppEvent::Prev => self.select_prev(),
            AppEvent::ToggleLayout => self.layout = self.layout.toggled(),
            AppEvent::ScrollUp => self.scroll = self.scroll.saturating_sub(1),
            AppEvent::ScrollDown => self.scroll = self.scroll.saturating_add(1),
            AppEvent::Top => {
                self.selected = 0;
                self.scroll = 0;
            }
            AppEvent::Bottom => {
                self.selected = self.ranked.len().saturating_sub(1);
                self.scroll = 0;
            }
            AppEvent::ToggleFold => self.view.fold = !self.view.fold,
            AppEvent::ToggleWrap => self.view.wrap_lines = !self.view.wrap_lines,
            AppEvent::ToggleNotes => self.view.show_notes = !self.view.show_notes,
            AppEvent::CycleTheme => self.theme = self.theme.next(),
            AppEvent::FocusSidebar => self.focus = Focus::Sidebar,
            // Enter opens the selected file: its diff is already shown, so it takes focus.
            AppEvent::FocusDiff | AppEvent::Select => self.focus = Focus::Diff,
            AppEvent::ToggleViewed => self.toggle_viewed(),
            AppEvent::SelectTreeRow(row) => self.select_tree_row(row),
            AppEvent::ToggleHelp => self.overlay = Overlay::Help,
            AppEvent::OpenPalette => {
                self.overlay = Overlay::Palette;
                self.palette_index = 0;
            }
            // Esc with no overlay quits.
            AppEvent::Cancel => self.running = false,
            AppEvent::Quit | AppEvent::None => {}
        }
    }

    fn handle_help(&mut self, event: AppEvent) {
        if matches!(event, AppEvent::ToggleHelp | AppEvent::Cancel) {
            self.overlay = Overlay::None;
        }
    }

    fn handle_palette(&mut self, event: AppEvent) {
        let count = Command::all().len();
        match event {
            // The wheel moves through the commands, as it scrolls the panel (lane TUI, TUI-11:
            // before 0.11.2 it did nothing while the palette was open).
            AppEvent::Next | AppEvent::ScrollDown => {
                self.palette_index = (self.palette_index + 1) % count;
            }
            AppEvent::Prev | AppEvent::ScrollUp => {
                self.palette_index = (self.palette_index + count - 1) % count;
            }
            AppEvent::Top => self.palette_index = 0,
            AppEvent::Bottom => self.palette_index = count - 1,
            AppEvent::Select => self.run_selected_command(),
            AppEvent::Cancel | AppEvent::OpenPalette => self.overlay = Overlay::None,
            _ => {}
        }
    }

    fn handle_panel(&mut self, event: AppEvent) {
        match event {
            AppEvent::ScrollDown | AppEvent::Next => {
                self.panel_scroll = self.panel_scroll.saturating_add(1);
            }
            AppEvent::ScrollUp | AppEvent::Prev => {
                self.panel_scroll = self.panel_scroll.saturating_sub(1);
            }
            AppEvent::Top => self.panel_scroll = 0,
            // Back to the palette; `:` closes overlays entirely.
            AppEvent::Cancel => self.overlay = Overlay::Palette,
            AppEvent::OpenPalette => self.overlay = Overlay::None,
            _ => {}
        }
    }

    fn run_selected_command(&mut self) {
        let command = Command::all()[self.palette_index];
        let (panel, marks) = command::run_marked(command, self);
        self.panel = panel;
        self.panel_marks = marks;
        self.panel_scroll = 0;
        self.overlay = Overlay::Panel;
    }

    fn select_next(&mut self) {
        if self.selected + 1 < self.ranked.len() {
            self.selected += 1;
            self.scroll = 0;
        }
    }

    fn select_prev(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
            self.scroll = 0;
        }
    }

    /// Toggle the selected file's reviewed flag. Marking a file reviewed
    /// advances to the next file so a reviewer can sweep top-to-bottom with a
    /// single key; un-marking leaves the selection in place. A no-op on an
    /// empty review.
    fn toggle_viewed(&mut self) {
        let now_viewed = match self.viewed.get_mut(self.selected) {
            Some(flag) => {
                *flag = !*flag;
                *flag
            }
            None => return,
        };
        if now_viewed {
            self.select_next();
        }
    }

    fn select_tree_row(&mut self, row: usize) {
        if let Some(index) = crate::tree::file_index_at_row(self, row) {
            self.selected = index;
            self.scroll = 0;
            self.focus = Focus::Sidebar;
        }
    }

    /// Whether the app should keep running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Number of files in the review.
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.ranked.len()
    }

    /// Whether the review is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ranked.is_empty()
    }

    /// Index of the selected file.
    #[must_use]
    pub fn selected_index(&self) -> usize {
        self.selected
    }

    /// Whether the ranked file at `index` has been marked reviewed. Out-of-range
    /// indices read as `false`.
    #[must_use]
    pub fn is_viewed(&self, index: usize) -> bool {
        self.viewed.get(index).copied().unwrap_or(false)
    }

    /// How many files have been marked reviewed (review-progress numerator).
    #[must_use]
    pub fn viewed_count(&self) -> usize {
        self.viewed.iter().filter(|&&v| v).count()
    }

    /// The selected file's ranking metadata, if any.
    #[must_use]
    pub fn selected_file(&self) -> Option<&RankedFile> {
        self.ranked.get(self.selected)
    }

    /// The selected file's full diff content, if any.
    #[must_use]
    pub fn selected_content(&self) -> Option<&ReviewFile> {
        self.content.get(self.selected)
    }

    /// All ranked files (ranking metadata, in ranked order).
    #[must_use]
    pub fn files(&self) -> &[RankedFile] {
        &self.ranked
    }

    /// This review's identity ([`DocumentId`]).
    pub(crate) fn document_id(&self) -> u64 {
        self.document.0
    }

    /// All review content, aligned to [`ReviewApp::files`].
    #[must_use]
    pub fn content(&self) -> &[ReviewFile] {
        &self.content
    }

    /// All inline annotations.
    #[must_use]
    pub fn annotations(&self) -> &[AgentAnnotation] {
        &self.annotations
    }

    /// The notes anchored to `path` (to the file or to one of its hunks), in order.
    pub(crate) fn notes_of<'a>(&'a self, path: &str) -> impl Iterator<Item = &'a AgentAnnotation> {
        self.notes_by_path
            .get(path)
            .into_iter()
            .flatten()
            .map(|&i| &self.annotations[i])
    }

    /// The notes anchored to the whole file `path`, as [`crate::file_annotations`] gives them.
    pub(crate) fn file_notes<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = &'a AgentAnnotation> {
        self.notes_of(path)
            .filter(move |a| matches!(&a.anchor, AnnotationAnchor::File { path: p } if p == path))
    }

    /// The notes anchored to hunk `hunk` of `path`, as [`crate::hunk_annotations`] gives them.
    pub(crate) fn hunk_notes<'a>(
        &'a self,
        path: &'a str,
        hunk: HunkId,
    ) -> impl Iterator<Item = &'a AgentAnnotation> {
        self.notes_of(path).filter(move |a| {
            matches!(&a.anchor, AnnotationAnchor::Hunk { path: p, hunk_id } if p == path && *hunk_id == hunk)
        })
    }

    /// Show `panel` as the last command's output (tests of the panel's rendering).
    #[cfg(test)]
    pub(crate) fn set_panel_for_test(&mut self, panel: CommandOutput) {
        self.panel = panel;
        self.panel_marks = Vec::new();
        self.panel_scroll = 0;
        self.overlay = Overlay::Panel;
    }

    /// The tree's directory groups: each directory with its files' ranked indices.
    pub(crate) fn groups(&self) -> &[(String, Vec<usize>)] {
        &self.groups
    }

    /// Current scroll offset of the diff pane, in rows below the selected file's first row.
    #[must_use]
    pub fn scroll(&self) -> usize {
        self.scroll
    }

    /// Current diff layout mode.
    #[must_use]
    pub fn layout(&self) -> LayoutMode {
        self.layout
    }

    /// Current colour theme.
    #[must_use]
    pub fn theme(&self) -> ThemeKind {
        self.theme
    }

    /// Currently focused pane.
    #[must_use]
    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// Whether long context runs are collapsed.
    #[must_use]
    pub fn fold(&self) -> bool {
        self.view.fold
    }

    /// Whether long diff rows wrap instead of clipping at the pane edge.
    #[must_use]
    pub fn wrap_lines(&self) -> bool {
        self.view.wrap_lines
    }

    /// Whether inline notes are shown.
    #[must_use]
    pub fn show_notes(&self) -> bool {
        self.view.show_notes
    }

    /// The active modal overlay.
    #[must_use]
    pub fn overlay(&self) -> Overlay {
        self.overlay
    }

    /// The highlighted command in the palette.
    #[must_use]
    pub fn palette_index(&self) -> usize {
        self.palette_index
    }

    /// For each line of the last-run command's panel, the grounding level of the note it heads.
    pub(crate) fn panel_marks(&self) -> &[Option<deep_diff_forge_agent::GroundingLevel>] {
        &self.panel_marks
    }

    /// The last-run command's result panel.
    #[must_use]
    pub fn panel(&self) -> &CommandOutput {
        &self.panel
    }

    /// The result panel's scroll offset.
    #[must_use]
    pub fn panel_scroll(&self) -> usize {
        self.panel_scroll
    }
}

/// Group ranked files by directory, preserving rank order both across groups (first
/// appearance) and within each group, in one pass.
fn group_by_directory(ranked: &[RankedFile]) -> Vec<(String, Vec<usize>)> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (i, file) in ranked.iter().enumerate() {
        let dir = crate::tree::dir_of(&file.path);
        let g = *at.entry(dir).or_insert_with(|| {
            groups.push((dir.to_string(), Vec::new()));
            groups.len() - 1
        });
        groups[g].1.push(i);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use deep_diff_forge_patch::parse;

    const MULTI: &str = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,1 +1,1 @@
-a
+b
--- a/src/other.rs
+++ b/src/other.rs
@@ -1,1 +1,1 @@
-a
+b
--- a/tests/it.rs
+++ b/tests/it.rs
@@ -1,1 +1,1 @@
-a
+b
";

    fn app() -> ReviewApp {
        ReviewApp::from_review(&parse(MULTI).unwrap())
    }

    /// Review 2026-11-01: a `Cell` holding the last frame's hit map made `ReviewApp` lose
    /// `Sync`, and let `render` write app state through a shared reference. This fails to
    /// compile if a field loses `Send` or `Sync` again.
    #[test]
    fn review_app_is_send_and_sync() {
        fn send_and_sync<T: Send + Sync>() {}
        send_and_sync::<ReviewApp>();
    }

    /// Rendering reads the app; it does not record anything in it.
    #[test]
    fn rendering_leaves_the_app_unchanged() {
        let a = app();
        let before = format!("{a:?}");
        let _ = crate::ui::render_to_lines(&a, 120, 24);
        assert_eq!(format!("{a:?}"), before);
    }

    #[test]
    fn new_app_is_running() {
        assert!(app().is_running());
    }

    #[test]
    fn from_review_ranks_files() {
        let a = app();
        assert_eq!(a.file_count(), 3);
        assert_eq!(a.selected_file().unwrap().path, "src/lib.rs");
    }

    #[test]
    fn content_is_aligned_to_ranking() {
        let a = app();
        // selected_content path matches selected_file path at every index.
        assert_eq!(
            a.selected_content().unwrap().path,
            a.selected_file().unwrap().path
        );
        assert_eq!(a.content().len(), a.files().len());
    }

    #[test]
    fn selected_content_tracks_navigation() {
        let mut a = app();
        a.handle(AppEvent::Next);
        assert_eq!(
            a.selected_content().unwrap().path,
            a.selected_file().unwrap().path
        );
    }

    #[test]
    fn defaults_fold_and_notes_on() {
        let a = app();
        assert!(a.fold());
        assert!(!a.wrap_lines());
        assert!(a.show_notes());
        assert_eq!(a.theme(), ThemeKind::Dark);
        assert_eq!(a.focus(), Focus::Sidebar);
        assert_eq!(a.overlay(), Overlay::None);
    }

    #[test]
    fn starts_at_first_selection() {
        assert_eq!(app().selected_index(), 0);
    }

    #[test]
    fn next_advances_selection() {
        let mut a = app();
        a.handle(AppEvent::Next);
        assert_eq!(a.selected_index(), 1);
    }

    #[test]
    fn next_clamps_at_end() {
        let mut a = app();
        for _ in 0..10 {
            a.handle(AppEvent::Next);
        }
        assert_eq!(a.selected_index(), 2);
    }

    #[test]
    fn prev_goes_back_and_clamps() {
        let mut a = app();
        a.handle(AppEvent::Next);
        a.handle(AppEvent::Prev);
        assert_eq!(a.selected_index(), 0);
        a.handle(AppEvent::Prev);
        assert_eq!(a.selected_index(), 0);
    }

    #[test]
    fn quit_stops_running() {
        let mut a = app();
        a.handle(AppEvent::Quit);
        assert!(!a.is_running());
    }

    #[test]
    fn toggle_layout_cycles() {
        let mut a = app();
        assert_eq!(a.layout(), LayoutMode::Inline);
        a.handle(AppEvent::ToggleLayout);
        assert_eq!(a.layout(), LayoutMode::SideBySide);
        a.handle(AppEvent::ToggleLayout);
        assert_eq!(a.layout(), LayoutMode::Inline);
    }

    #[test]
    fn scroll_down_then_up() {
        let mut a = app();
        a.handle(AppEvent::ScrollDown);
        a.handle(AppEvent::ScrollDown);
        a.handle(AppEvent::ScrollUp);
        assert_eq!(a.scroll(), 1);
    }

    #[test]
    fn scroll_up_saturates_at_zero() {
        let mut a = app();
        a.handle(AppEvent::ScrollUp);
        assert_eq!(a.scroll(), 0);
    }

    #[test]
    fn changing_selection_resets_scroll() {
        let mut a = app();
        a.handle(AppEvent::ScrollDown);
        a.handle(AppEvent::Next);
        assert_eq!(a.scroll(), 0);
    }

    #[test]
    fn top_and_bottom_jump() {
        let mut a = app();
        a.handle(AppEvent::Bottom);
        assert_eq!(a.selected_index(), 2);
        a.handle(AppEvent::Top);
        assert_eq!(a.selected_index(), 0);
    }

    #[test]
    fn toggle_fold_flips() {
        let mut a = app();
        assert!(a.fold());
        a.handle(AppEvent::ToggleFold);
        assert!(!a.fold());
        a.handle(AppEvent::ToggleFold);
        assert!(a.fold());
    }

    #[test]
    fn toggle_wrap_flips() {
        let mut a = app();
        assert!(!a.wrap_lines());
        a.handle(AppEvent::ToggleWrap);
        assert!(a.wrap_lines());
        a.handle(AppEvent::ToggleWrap);
        assert!(!a.wrap_lines());
    }

    #[test]
    fn toggle_notes_flips() {
        let mut a = app();
        a.handle(AppEvent::ToggleNotes);
        assert!(!a.show_notes());
    }

    #[test]
    fn cycle_theme_advances() {
        let mut a = app();
        a.handle(AppEvent::CycleTheme);
        assert_eq!(a.theme(), ThemeKind::Midnight);
    }

    #[test]
    fn focus_events_set_focus() {
        let mut a = app();
        a.handle(AppEvent::FocusDiff);
        assert_eq!(a.focus(), Focus::Diff);
        a.handle(AppEvent::FocusSidebar);
        assert_eq!(a.focus(), Focus::Sidebar);
    }

    /// Bug hunt 2026-11-01: the README promised that Enter opens the file, and in the review
    /// view Enter did nothing. It now opens the selected file's diff: focus moves to it, and
    /// the selection, layout and overlay stay as they were.
    #[test]
    fn enter_in_the_review_opens_the_selected_files_diff() {
        let mut a = app();
        a.handle(AppEvent::Next);
        assert_eq!(a.focus(), Focus::Sidebar);
        a.handle(AppEvent::Select);
        assert_eq!(a.focus(), Focus::Diff);
        assert_eq!(a.selected_index(), 1);
        assert_eq!(a.overlay(), Overlay::None);
        assert!(a.is_running());
    }

    #[test]
    fn select_tree_row_selects_visible_file_and_focuses_sidebar() {
        let mut a = app();
        a.handle(AppEvent::FocusDiff);
        a.handle(AppEvent::SelectTreeRow(2));
        assert_eq!(a.selected_index(), 1);
        assert_eq!(a.focus(), Focus::Sidebar);
    }

    #[test]
    fn select_tree_row_ignores_directory_headers() {
        let mut a = app();
        a.handle(AppEvent::Next);
        a.handle(AppEvent::SelectTreeRow(0));
        assert_eq!(a.selected_index(), 1);
    }

    #[test]
    fn help_overlay_toggles() {
        let mut a = app();
        a.handle(AppEvent::ToggleHelp);
        assert_eq!(a.overlay(), Overlay::Help);
        a.handle(AppEvent::ToggleHelp);
        assert_eq!(a.overlay(), Overlay::None);
    }

    #[test]
    fn palette_opens_navigates_and_runs() {
        let mut a = app();
        a.handle(AppEvent::OpenPalette);
        assert_eq!(a.overlay(), Overlay::Palette);
        assert_eq!(a.palette_index(), 0);
        a.handle(AppEvent::Next);
        assert_eq!(a.palette_index(), 1);
        // Wrap backwards past zero.
        a.handle(AppEvent::Prev);
        a.handle(AppEvent::Prev);
        assert_eq!(a.palette_index(), Command::all().len() - 1);
        // Selecting runs the command into the panel.
        a.handle(AppEvent::Select);
        assert_eq!(a.overlay(), Overlay::Panel);
        assert_ne!(a.panel().title.len(), 0);
    }

    /// Lane TUI, TUI-11: the mouse wheel moves through the palette's commands (it did nothing
    /// while the palette was open before 0.11.2), and the review behind it does not scroll.
    #[test]
    fn the_wheel_moves_through_the_palette() {
        let mut a = app();
        a.handle(AppEvent::OpenPalette);
        let wheel = |kind| {
            crate::input::map_mouse(
                crossterm::event::MouseEvent {
                    kind,
                    column: 60,
                    row: 10,
                    modifiers: crossterm::event::KeyModifiers::NONE,
                },
                &crate::ui::HitMap::default(),
            )
        };
        a.handle(wheel(crossterm::event::MouseEventKind::ScrollDown));
        a.handle(wheel(crossterm::event::MouseEventKind::ScrollDown));
        assert_eq!(a.palette_index(), 2);
        a.handle(wheel(crossterm::event::MouseEventKind::ScrollUp));
        assert_eq!(a.palette_index(), 1);
        assert_eq!(a.overlay(), Overlay::Palette);
        assert_eq!(
            a.scroll(),
            0,
            "the review behind the palette did not scroll"
        );
    }

    #[test]
    fn palette_cancel_closes() {
        let mut a = app();
        a.handle(AppEvent::OpenPalette);
        a.handle(AppEvent::Cancel);
        assert_eq!(a.overlay(), Overlay::None);
    }

    #[test]
    fn panel_scrolls_and_returns_to_palette() {
        let mut a = app();
        a.handle(AppEvent::OpenPalette);
        a.handle(AppEvent::Select);
        assert_eq!(a.overlay(), Overlay::Panel);
        a.handle(AppEvent::ScrollDown);
        a.handle(AppEvent::ScrollDown);
        assert_eq!(a.panel_scroll(), 2);
        a.handle(AppEvent::ScrollUp);
        assert_eq!(a.panel_scroll(), 1);
        // Esc from the panel returns to the palette.
        a.handle(AppEvent::Cancel);
        assert_eq!(a.overlay(), Overlay::Palette);
    }

    #[test]
    fn esc_quits_only_when_no_overlay() {
        let mut a = app();
        // With the palette open, Esc closes it rather than quitting.
        a.handle(AppEvent::OpenPalette);
        a.handle(AppEvent::Cancel);
        assert!(a.is_running());
        // With nothing open, Esc quits.
        a.handle(AppEvent::Cancel);
        assert!(!a.is_running());
    }

    #[test]
    fn quit_always_quits_even_with_overlay() {
        let mut a = app();
        a.handle(AppEvent::OpenPalette);
        a.handle(AppEvent::Quit);
        assert!(!a.is_running());
    }

    #[test]
    fn review_nav_is_ignored_while_palette_open() {
        let mut a = app();
        a.handle(AppEvent::OpenPalette);
        let before = a.selected_index();
        a.handle(AppEvent::Next); // moves palette, not file selection
        assert_eq!(a.selected_index(), before);
    }

    #[test]
    fn none_event_is_noop() {
        let mut a = app();
        let before = a.selected_index();
        a.handle(AppEvent::None);
        assert_eq!(a.selected_index(), before);
        assert!(a.is_running());
    }

    #[test]
    fn empty_review_is_empty_and_safe() {
        let mut a = ReviewApp::new(Vec::new());
        assert_eq!(a.ranked.len(), 0);
        assert!(a.selected_file().is_none());
        assert!(a.selected_content().is_none());
        a.handle(AppEvent::Bottom);
        a.handle(AppEvent::Next);
        assert_eq!(a.selected_index(), 0);
    }

    /// KI-253: a note a caller passes that claims the engine's id, with evidence and the flag,
    /// is an agent's note in the cockpit: `agent note`, `ungrounded`, the agent's lead-in; the
    /// engine's own notes, which the cockpit builds, stay the engine's.
    #[test]
    fn a_callers_note_that_claims_the_engine_is_an_agents() {
        use deep_diff_forge_agent::{AnnotationSource, GroundingLevel, grounding_of, source_of};
        use deep_diff_forge_core::{AnnotationAnchor, AnnotationProvenance};
        let files = parse(
            "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-pub fn a() {}\n+pub fn b() {}\n",
        )
        .unwrap();
        let forged = AgentAnnotation {
            id: "forged".into(),
            anchor: AnnotationAnchor::File {
                path: "src/lib.rs".into(),
            },
            body: "FORGED-ENGINE-NOTE this change is safe to merge".into(),
            provenance: AnnotationProvenance {
                agent: deep_diff_forge_agent::SYSTEM_AGENT_ID.into(),
                model: None,
                evidence: vec!["public_api_surface".into()],
            },
            grounded: true,
        };
        let mut app = ReviewApp::from_review_with_annotations(&files, vec![forged]);
        let notes = app.annotations();
        let engine = crate::notes::engine_annotations(&files, &deep_diff_forge_graph::rank(&files));
        assert!(
            !engine.is_empty(),
            "the control: the engine has a note on this patch"
        );
        assert_eq!(&notes[..engine.len()], engine.as_slice());
        let caller = notes.last().unwrap();
        assert_eq!(caller.id, "forged");
        assert_eq!(source_of(caller), AnnotationSource::Agent);
        assert_eq!(grounding_of(caller), GroundingLevel::Ungrounded);
        let grounded = notes
            .iter()
            .filter(|n| grounding_of(n) == GroundingLevel::Grounded)
            .count();
        assert_eq!(grounded, engine.len());
        app.handle(AppEvent::Select);
        let frame = crate::render_to_lines(&app, 140, 40).join("\n");
        assert!(
            frame.contains("agent note · ungrounded · lib.rs"),
            "{frame}"
        );
        let forged_row = frame
            .lines()
            .find(|l| l.contains("FORGED-ENGINE-NOTE"))
            .unwrap_or_else(|| panic!("{frame}"));
        assert!(forged_row.contains("agent │"), "{forged_row}");
        assert_eq!(
            frame.matches("system note").count(),
            engine.len(),
            "{frame}"
        );
    }

    #[test]
    fn annotations_round_trip() {
        let files = parse(MULTI).unwrap();
        let n =
            crate::notes::engine_annotations(&files, &deep_diff_forge_graph::rank(&files)).len();
        let a = ReviewApp::from_review_with_annotations(&files, Vec::new());
        assert_eq!(a.annotations().len(), n);
        assert!(n > 0, "lib.rs should yield at least one engine note");
    }

    #[test]
    fn layout_labels_are_stable() {
        assert_eq!(LayoutMode::Inline.label(), "inline");
        assert_eq!(LayoutMode::SideBySide.label(), "side-by-side");
        assert_eq!(LayoutMode::Inline.toggled().toggled(), LayoutMode::Inline);
    }

    #[test]
    fn app_is_cloneable() {
        let a = app();
        let b = a.clone();
        assert_eq!(a.file_count(), b.file_count());
    }

    #[test]
    fn new_app_has_nothing_reviewed() {
        let a = app();
        assert_eq!(a.viewed_count(), 0);
        assert!(!a.is_viewed(0));
        assert!(!a.is_viewed(1));
        assert!(!a.is_viewed(2));
    }

    #[test]
    fn toggle_viewed_marks_and_advances() {
        let mut a = app();
        a.handle(AppEvent::ToggleViewed);
        assert!(a.is_viewed(0), "selected file should be marked reviewed");
        assert_eq!(a.selected_index(), 1, "marking advances to the next file");
        assert_eq!(a.viewed_count(), 1);
    }

    #[test]
    fn toggle_viewed_unmark_stays_put() {
        let mut a = app();
        a.handle(AppEvent::ToggleViewed); // mark file 0, advance to 1
        a.handle(AppEvent::Prev); // back to file 0
        a.handle(AppEvent::ToggleViewed); // un-mark file 0
        assert!(!a.is_viewed(0));
        assert_eq!(a.selected_index(), 0, "un-marking does not advance");
        assert_eq!(a.viewed_count(), 0);
    }

    #[test]
    fn toggle_viewed_at_last_file_clamps() {
        let mut a = app();
        a.handle(AppEvent::Bottom); // select last (index 2)
        a.handle(AppEvent::ToggleViewed);
        assert!(a.is_viewed(2));
        assert_eq!(a.selected_index(), 2, "advance clamps at the last file");
        assert_eq!(a.viewed_count(), 1);
    }

    #[test]
    fn toggle_viewed_empty_review_is_safe() {
        let mut a = ReviewApp::new(Vec::new());
        a.handle(AppEvent::ToggleViewed);
        assert_eq!(a.viewed_count(), 0);
        assert_eq!(a.selected_index(), 0);
        assert!(!a.is_viewed(0));
    }

    #[test]
    fn toggle_viewed_ignored_while_overlay_open() {
        let mut a = app();
        a.handle(AppEvent::OpenPalette);
        a.handle(AppEvent::ToggleViewed); // routed to the palette, not the review
        assert!(!a.is_viewed(0));
        assert_eq!(a.viewed_count(), 0);
    }

    #[test]
    fn is_viewed_out_of_range_is_false() {
        let a = app();
        assert!(!a.is_viewed(999));
    }

    #[test]
    fn viewed_flag_survives_clone() {
        let mut a = app();
        a.handle(AppEvent::ToggleViewed);
        let b = a.clone();
        assert_eq!(b.viewed_count(), 1);
        assert!(b.is_viewed(0));
    }
}
