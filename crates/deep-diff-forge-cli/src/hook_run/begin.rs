//! How a session begins in a project (package NOANS of 0.11.2, registers KI-489, KI-499 and KI-500;
//! Vesper's answers 30 to 34 and 53): what it starts from is retained before Git is asked for it
//! ([`super::pending`]), and its start is confirmed in the project's ledger in one guarded step
//! ([`Session::commits`]), which the starts before it that were not confirmed go through first.

use super::pending::{
    self, Before, Entry, Held, Kind, Listed, Proposal, Repository, Unusable, Who,
};
use super::{
    At, Base, Deadline, Hold, Input, Place, Project, ReasonClass, ResumePhase, Session, Target,
    Tips, Turn, Why, Work, Writable, commit_of, goes_on, own_directory, registered_trees,
    resuming_in, tree_instance, write_wait,
};
use crate::ledger::{Baseline, Extent};
use deep_diff_forge_patch::{Presence, TreeInventory};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// Whether this hook may begin its session: by the turn it has at the session's state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Owns {
    /// Another hook of the session is at work, or nothing asks for it (the stateless stop).
    #[default]
    No,
    Yes,
    /// The session's lock cannot be taken, for another cause than a holder: nothing of its start is
    /// retained, and the ledger is written as before.
    Unlocked,
    /// The file system of the state directory has no locks.
    NoLocks,
}

/// Where a hook found what its session starts from, beside Git's own answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Kept {
    /// Nowhere.
    #[default]
    No,
    /// In its own start in the ledger, its state being gone.
    InLedger,
    /// In what an earlier hook retained.
    Earlier,
    /// This hook has retained it.
    Now,
}

/// The first record that a hook would propose for a start that is not retained.
#[derive(Debug, Default)]
struct First {
    proposal: Option<Proposal>,
    /// Whether that start may be recorded without one ([`Entry::alone`]).
    alone: bool,
}

/// What a commit's last look keeps for itself ([`Session::last_look`]): the directory, and its write turn.
pub(super) type Look = (Rc<At>, nix::fcntl::Flock<std::fs::File>);

/// What a hook knows of the start of its session while that is not confirmed.
#[derive(Debug, Default)]
pub(super) struct Beginning {
    owns: Owns,
    /// This hook is the session's start.
    pub(super) at_start: bool,
    /// The start as it is retained, or as it will be.
    entry: Option<Entry>,
    kept: Kept,
    first: First,
    /// The commits of the first record that is proposed.
    tips: Option<Vec<String>>,
    /// The starts of other sessions that were not confirmed as this hook looked.
    others: Vec<Entry>,
    /// Of those, the ones whose commit was known by the files alone, and that Git names now.
    settled: Vec<(Who, String)>,
    /// Why the session's start, or the project's first record, is not confirmed.
    pub(super) unconfirmed: Option<String>,
    /// Why a hook of this session must be held, whatever else it finds.
    pub(super) hold: Option<Hold>,
    /// This hook completed a pending resumption.
    pub(super) went_on: bool,
}

/// What a state says for the list of commits of a session that was found again by its own start in the
/// ledger ([`Session::tips`]).
pub(super) const LIST_LOST: &str = "this session's state was gone, and its base was found in its own start in the project's ledger";

/// What is retained of a start from `base`.
fn kind_of(base: &Base) -> Kind {
    match base {
        Base::Commit(id) => Kind::Start { base: id.clone() },
        Base::NoCommit => Kind::Empty { orphan: false },
        Base::Orphan => Kind::Empty { orphan: true },
    }
}

/// Why nothing can be begun on a file system without locks (Vesper's answer 34, point 1).
fn no_locks(dir: &Path, why: &str) -> String {
    format!(
        "The file system of {} does not support the locks DDF needs to initialize this session ({why}). No new session base or ledger start was recorded by this initialization.",
        super::shown(dir)
    )
}

/// `entry` in words, for a person who gives that start up: its file, and what removing it gives up
/// (Vesper's answer 33, point 4).
fn given_up(file: &Path) -> String {
    format!(
        "What is known of that start is kept in the file \"{}\". DDF does not remove it by itself. Removing it gives that start up: its base is not recovered, and commits made since it began may never be judged by these hooks. A session begun after that with source `startup` is recorded anew, subject to the project's ledger and policy.",
        deep_diff_forge_core::quoted_escape(&file.to_string_lossy())
    )
}

/// Whether a registered working tree of `trees` is known not to be at its place, and of each other it is
/// known whether it is: one that cannot be looked at is not gone.
fn known_gone(trees: &TreeInventory) -> bool {
    trees.unresolved.is_empty()
        && !(trees.trees.iter()).any(|tree| matches!(tree.place, Presence::Unavailable(_)))
        && !trees.all_there()
}

impl Session {
    /// Say in what turn at its state this hook works.
    pub(super) fn works_in(&mut self, turn: &Turn) {
        self.begin.owns = match turn {
            Turn::Mine(_) => Owns::Yes,
            Turn::Unlockable(_) => Owns::Unlocked,
            Turn::NoLocks(_) => Owns::NoLocks,
            Turn::Taken | Turn::NoDirectory(_) => Owns::No,
        };
    }

    /// This session's start is not established, for `why`: each stop is held, and the caller says why.
    fn unstarted(&mut self, why: &str) -> Why {
        self.begin.hold = Some(Hold::unstarted(why));
        Why::new(ReasonClass::StateNoBaseline, why)
    }

    fn unusable(&mut self, why: &Unusable) -> Why {
        let text = self.unusable_words(why);
        self.unstarted(&text)
    }

    fn unusable_words(&self, why: &Unusable) -> String {
        match why {
            Unusable::NoLocks(errno) => no_locks(&self.dir, errno.desc()),
            Unusable::Busy => "another hook held the lock of the starts that are not recorded yet for longer than this one waits. It can be tried again".to_owned(),
            Unusable::Absent(why) | Unusable::Unknown(why) => format!(
                "the starts that are not recorded yet, in {}, could not be read whole ({why}), so whether an earlier one is open is not known",
                super::shown(&self.dir.join("pending"))
            ),
        }
    }

    /// The repository and the start of this session in the working tree `place`, where this hook may
    /// begin it there.
    fn beginning_at(&self, place: &Place) -> Option<(Repository, Who)> {
        let linked = place.git_dir != place.common;
        // (a tree known by its path alone is refused later: [`super::begin_in_ledger`])
        let unknown = linked && super::instance_of(&place.git_dir).is_none();
        if self.begin.owns == Owns::No || unknown || self.inside(&place.top).is_some() {
            return None;
        }
        Some((
            Repository::of(place)?,
            Who::of(&self.file, &tree_instance(place))?,
        ))
    }

    /// Before Git is asked what a session with no recorded project starts from at `place`: read the
    /// starts that are not confirmed, this session's own among them, and retain that this one began,
    /// unless it goes on with a conversation (its note says so) or the ledger names its own start.
    pub(super) fn opens(
        &mut self,
        input: &Input,
        place: &Place,
        deadline: Deadline,
    ) -> Result<(), Why> {
        let Some((repository, who)) = self.beginning_at(place) else {
            return Ok(());
        };
        if self.begin.owns == Owns::Unlocked {
            return Ok(());
        }
        if self.begin.owns == Owns::NoLocks {
            let why = no_locks(&self.dir, "the session's lock is not supported there");
            return Err(self.unstarted(&why));
        }
        let at = self.note_directory().ok();
        // (a hook that will retain nothing makes no directory for it)
        let begins = !goes_on(input, self) && !Self::has_own_start(input, place);
        let wait = store_wait(deadline);
        let held = match pending::hold(&self.dir, at.as_deref(), begins, wait) {
            Ok(held) => Some(held),
            Err(Unusable::Absent(_)) => None,
            Err(why) => return Err(self.unusable(&why)),
        };
        let listed = match held.as_ref().map(|held| held.list(&repository)) {
            Some(Ok(listed)) => listed,
            Some(Err(why)) => return Err(self.unusable(&why)),
            None => Listed::default(),
        };
        if let (Some(held), Some(own)) = (&held, listed.of(&who)) {
            match held.tips(own) {
                Ok(tips) => self.begin.tips = tips,
                Err(why) => {
                    let why = format!(
                        "of what is kept of this session's start {why}. {}",
                        given_up(&held.path(&repository, &who))
                    );
                    return Err(self.unstarted(&why));
                }
            }
            self.begin.entry = Some(own.clone());
            self.begin.kept = Kept::Earlier;
        } else if begins {
            let (named, id) = pending::head_by_files(place);
            let resumptions =
                (at.as_deref()).and_then(|at| pending::resumptions(at, &repository, &who.worktree));
            let mut entry = Entry {
                seq: 0,
                repository,
                who: who.clone(),
                kind: Kind::Unresolved {
                    head: named,
                    id,
                    cause: "the hook that began this start ended before it knew".to_owned(),
                },
                proposal: None,
                alone: false,
                before: pending::before(&place.own),
                earlier: Vec::new(),
                pending: resumptions
                    .map(|all| all.into_iter().map(|(session, _)| session).collect()),
            };
            if (held.as_ref()).is_some_and(|held| held.publish(&mut entry, &listed, None).is_ok()) {
                self.begin.kept = Kept::Now;
            }
            self.begin.entry = Some(entry);
        }
        drop(held);
        self.begin.others = (listed.entries.into_iter())
            .filter(|entry| entry.who != who)
            .collect();
        self.settle(place, deadline);
        Ok(())
    }

    /// Whether a whole ledger names a start of this session in this working tree.
    fn has_own_start(input: &Input, place: &Place) -> bool {
        crate::ledger::own_starts(&place.own, &input.session, &tree_instance(place), None)
            .is_ok_and(|(own, _)| !own.is_empty())
    }

    /// Have Git name the commits of other sessions' starts that were known by the files alone, where no
    /// later start of their working tree stands in the ledger.
    fn settle(&mut self, place: &Place, deadline: Deadline) {
        for entry in &self.begin.others {
            let Kind::Unresolved { id: Some(id), .. } = &entry.kind else {
                continue;
            };
            let superseded = entry.from().is_none_or(|from| {
                let range = (from, u64::MAX);
                crate::ledger::start_between(&place.own, "", &entry.who.worktree, range)
                    != Ok(false)
            });
            if !superseded && commit_of(place, deadline, id).is_ok_and(|named| named == *id) {
                self.begin.settled.push((entry.who.clone(), id.clone()));
            }
        }
    }

    /// What is known of the commit this session starts from without a new look at `HEAD`: by what an
    /// earlier hook of it retained, or by its own start in the ledger. `Ok(None)`: nothing is, and none
    /// was to be. `Err`: it cannot be verified, and nothing is taken in its place.
    pub(super) fn base_known(
        &mut self,
        input: &Input,
        place: &Place,
        deadline: Deadline,
    ) -> Result<Option<Base>, Why> {
        let id = match (&self.begin.entry, self.begin.kept == Kept::Earlier) {
            (Some(entry), true) => match &entry.kind {
                Kind::Start { base } => base.clone(),
                Kind::Empty { orphan: true } => return Ok(Some(Base::Orphan)),
                Kind::Empty { orphan: false } => return Ok(Some(Base::NoCommit)),
                Kind::Unresolved { id: Some(id), .. } => id.clone(),
                Kind::Unresolved { .. } => {
                    let file = self.entry_file(entry);
                    let why = format!(
                        "an earlier hook of this session could not read the commit it began from, and what was kept does not name it: the commit HEAD names now is not taken for it. {}",
                        given_up(&file)
                    );
                    return Err(self.unstarted(&why));
                }
            },
            _ if self.begin.owns != Owns::Yes || goes_on(input, self) => return Ok(None),
            _ => {
                let tree = tree_instance(place);
                let own = crate::ledger::own_starts(&place.own, &input.session, &tree, None);
                // (a ledger that is not whole: [`super::begin_in_ledger`] refuses it)
                let Ok((own, _)) = own else {
                    return Ok(None);
                };
                match own.as_slice() {
                    [] => return Ok(None),
                    [one] => {
                        if !matches!(crate::ledger::first_baseline(&place.own), Ok(Some(_))) {
                            return Err(self.unstarted("this session's state is gone, and its own start in the project's ledger stands beside no first record of the project: which commits are its own is not known"));
                        }
                        self.begin.kept = Kept::InLedger;
                        one.clone()
                    }
                    _ => {
                        return Err(self.unstarted("the project's ledger names more than one commit that this session began from in this working tree, and none of them is taken"));
                    }
                }
            }
        };
        match commit_of(place, deadline, &id) {
            Ok(named) if named == id => Ok(Some(Base::Commit(id))),
            Ok(_) | Err(_) => Err(self.unstarted(
                "the commit this session began from is recorded, and Git could not name it now",
            )),
        }
    }

    /// The file of `entry`, as a person finds it.
    fn entry_file(&self, entry: &Entry) -> std::path::PathBuf {
        entry.file_in(&self.dir)
    }

    /// `base` is what this session starts from.
    pub(super) fn starts_from(&mut self, base: &Base) {
        if let Some(entry) = &mut self.begin.entry
            && matches!(entry.kind, Kind::Unresolved { .. })
        {
            entry.kind = kind_of(base);
        }
    }

    /// The commits that were there as this session began could not be listed: retain
    /// what is known all the same. Nothing is retained of a resumption: its earlier base is not looked up
    /// yet, and `HEAD` is not it; its note stands.
    pub(super) fn unlisted(&self, deadline: Deadline) {
        let at = self.note_directory().ok();
        let entry = self.begin.entry.as_ref().filter(|_| self.is_retained());
        let Some(mut entry) = entry.cloned() else {
            return;
        };
        let wait = store_wait(deadline);
        if let Ok(held) = pending::hold(&self.dir, at.as_deref(), true, wait)
            && let Ok(listed) = held.list(&entry.repository)
        {
            let _ = held.publish(&mut entry, &listed, None);
        }
    }

    /// `project` and its list of commits `tips` as they were read now, made what is known of this
    /// session's start: with the list an earlier hook retained, with none where that is gone, and with
    /// the first record it proposes where the project has none.
    pub(super) fn listed(
        &mut self,
        place: &Place,
        project: &mut Project,
        tips: &mut Option<Vec<String>>,
    ) {
        let without = |project: &mut Project, tips: &mut Option<Vec<String>>, why: &str| {
            (project.tips_sha256, project.tips_count) = (String::new(), 0);
            project.no_baseline = Some(why.to_owned());
            *tips = None;
        };
        if self.begin.kept == Kept::InLedger {
            // (the ledger does not say which hook of the session wrote it: a stop says so)
            project.by_start = false;
            return without(project, tips, LIST_LOST);
        }
        let first = !matches!(crate::ledger::first_baseline(&place.own), Ok(Some(_)));
        if self.begin.kept == Kept::Earlier {
            let alone = self.begin.entry.as_ref().is_some_and(|entry| entry.alone);
            if let Some(kept) = &self.begin.tips {
                project.tips_sha256 = super::tips_text(kept).1;
                project.tips_count = kept.len();
                project.no_baseline = None;
                *tips = Some(kept.clone());
            } else if first && !alone {
                without(
                    project,
                    tips,
                    "a hook of this session could not list them when it began, and the project has no first record",
                );
            }
            return;
        }
        if !first || !matches!(self.begin.owns, Owns::Yes | Owns::Unlocked) {
            return;
        }
        let (proposal, alone) = match &mut self.begin.entry {
            Some(entry) => (&mut entry.proposal, &mut entry.alone),
            None => (&mut self.begin.first.proposal, &mut self.begin.first.alone),
        };
        let Some(listed) = tips
            .as_ref()
            .filter(|l| l.len() <= crate::ledger::BASELINE_TIPS)
        else {
            // (more than a first record names, or than a hook reads: that does not pass)
            *alone = true;
            return;
        };
        // (no first record of the project while the history of a registered tree could not be read:
        // what it alone names would be taken for later work; Vesper's answer 29, point 9)
        let trees = registered_trees(&place.common);
        if trees.as_ref().is_ok_and(known_gone) {
            // (one of them is known not to be at its place: the start stands without a first record, which
            // a session makes that begins when every one can be read: [`super::NO_FIRST_RECORD`])
            *alone = true;
        } else if trees.is_ok_and(|trees| trees.all_there()) {
            let head = match &project.base {
                Base::Commit(id) => Some(id.clone()),
                Base::NoCommit | Base::Orphan => None,
            };
            *proposal = Some(Proposal {
                head,
                count: listed.len(),
                sha256: super::tips_text(listed).1,
            });
            self.begin.tips = Some(listed.clone());
        }
    }

    /// The start this resumption goes on with where it is one that the part of the ledger its note fixed
    /// (`target`) cannot name: one of the same working tree that was open when the resumption began, with
    /// no start of another session after it there. `Ok(None)`: there is none, and the ledger answers.
    /// `Err`: there is one, and it is not settled.
    pub(super) fn opened_before(
        &self,
        input: &Input,
        place: &Place,
        target: &Target,
        deadline: Deadline,
    ) -> Result<Option<Base>, Hold> {
        let mine = Who::of(&self.file, &target.worktree);
        let held = |entry: &Entry, why: &str| {
            Hold::unstarted(&format!(
                "a start before it in this working tree was never recorded, and {why}. {}",
                given_up(&self.entry_file(entry))
            ))
        };
        for entry in self.begin.others.iter().rev() {
            if entry.who.worktree != target.worktree {
                continue;
            }
            let from = entry.from();
            if from.is_some_and(|from| from > target.ledger.bytes) {
                continue;
            }
            let after = entry.pending.as_ref().map(|pending| {
                pending
                    .iter()
                    .any(|session| mine.as_ref().is_some_and(|mine| mine.is(session)))
            });
            if after == Some(true) {
                continue;
            }
            let (Some(from), Some(_)) = (from, after) else {
                return Err(held(
                    entry,
                    "whether this resumption began after it is not known",
                ));
            };
            let range = (from, target.ledger.bytes);
            match crate::ledger::start_between(&place.own, &input.session, &target.worktree, range)
            {
                Ok(true) => return Ok(None),
                Ok(false) => {}
                Err(_) => return Err(Hold::unverified_base()),
            }
            let id = match &entry.kind {
                Kind::Empty { orphan: true } => return Ok(Some(Base::Orphan)),
                Kind::Empty { orphan: false } => return Ok(Some(Base::NoCommit)),
                Kind::Start { base } => Some(base),
                Kind::Unresolved { .. } => self.settled(&entry.who),
            };
            return match id {
                Some(id) if commit_of(place, deadline, id).is_ok_and(|named| named == *id) => {
                    Ok(Some(Base::Commit(id.clone())))
                }
                Some(_) => Err(held(entry, "Git could not name its commit now")),
                None => Err(held(entry, "the commit it began from is not known")),
            };
        }
        Ok(None)
    }

    fn settled(&self, who: &Who) -> Option<&String> {
        (self.begin.settled.iter()).find_map(|(settled, id)| (settled == who).then_some(id))
    }
}

/// The hold of a session whose starts in the ledger do not agree (Vesper's answer 53, point 3).
pub(super) fn two_starts() -> Hold {
    Hold::unstarted(
        "the project's ledger names more than one commit that this session began from in this working tree, or another than the one its resumption goes on with, and none of them is taken",
    )
}

/// What became of the ledger's part of a start ([`Session::commits`]).
pub(super) type Committed = Result<bool, String>;

/// What a commit holds while it writes to the ledger: the starts that are not recorded (where they can
/// be kept) and the write turn of the state directory, both in the directory `at`.
struct Guarded<'a> {
    _turn: nix::fcntl::Flock<std::fs::File>,
    at: &'a At,
    held: Option<Held>,
    listed: Listed,
    own: &'a Path,
    project: crate::policy_record::ProjectLock,
    deadline: Deadline,
}

/// The most entries of a repository among which a recorded one is kept for an earlier one that is open.
const EXPLAINING: usize = 32;

/// How long a hook waits for the project lock and for the lock of the starts that are not recorded: for
/// each a third of the time it has left then, and at most as long as a stop waits for the project lock. A
/// session begins with them, and each hook ahead gives what it writes to the disk before it lets go.
fn store_wait(deadline: Deadline) -> Duration {
    (deadline.left() / 3)
        .min(super::PROJECT_LOCK_WAIT)
        .max(write_wait(deadline))
}

impl Guarded<'_> {
    fn no_first_record(&self) -> bool {
        !matches!(crate::ledger::first_baseline(self.own), Ok(Some(_)))
    }

    /// Have the ledger hold the start `entry`, which began from `base`, and with it the first record of
    /// the project that it proposes with `tips`. `Ok(true)`: this wrote the first record.
    fn begin(&self, entry: &Entry, base: Option<&str>, tips: Option<Vec<String>>) -> Committed {
        let starts: Vec<&Who> = (entry.earlier.iter())
            .chain(self.listed.entries.iter().map(|listed| &listed.who))
            .filter(|who| **who != entry.who)
            .collect();
        let explained: Vec<(&str, &str)> = (starts.iter())
            .map(|who| (who.key(), who.worktree.as_str()))
            .collect();
        let baseline = (entry.proposal.as_ref())
            .zip(tips)
            .map(|(proposal, tips)| Baseline {
                tips,
                head: proposal.head.clone(),
            });
        let none = Extent::empty();
        let begin = crate::ledger::Begin {
            key: entry.who.key(),
            worktree: &entry.who.worktree,
            base,
            baseline: baseline.as_ref(),
            alone: entry.alone,
            before: match &entry.before {
                Before::Absent => Some(&none),
                Before::Extent(extent) => Some(extent),
                Before::Unread => None,
            },
            explained: &explained,
        };
        let wait = super::LEDGER_WAIT.min(self.deadline.left());
        crate::ledger::begin(self.own, &begin, Some(&self.project), wait)
    }

    /// Have the ledger hold the starts of others that it can, in the order they began in: those that it
    /// holds now, and the first that it does not. `mine` is no other's.
    fn others(&self, session: &Session, mine: Option<&Who>) -> (Vec<&Entry>, Option<&Entry>) {
        let (mut confirmed, mut open) = (Vec::new(), None);
        for entry in &self.listed.entries {
            if Some(&entry.who) == mine {
                continue;
            }
            let named;
            let base = match &entry.kind {
                Kind::Start { base } => Some(Some(base.as_str())),
                Kind::Empty { .. } => Some(None),
                // (one that its own session recorded since has been asked of Git by that)
                Kind::Unresolved { .. } => {
                    named = session.settled(&entry.who).cloned().or_else(|| {
                        let who = &entry.who;
                        crate::ledger::start_of(self.own, who.key(), &who.worktree)
                    });
                    named.as_deref().map(Some)
                }
            };
            let first = self.no_first_record();
            // (no first record of the project past a start that still needs one)
            let recorded = base
                .filter(|_| !first || open.is_none())
                .is_some_and(|base| {
                    let tips = match &self.held {
                        Some(held) if first => held.tips(entry),
                        _ => Ok(None),
                    };
                    tips.and_then(|tips| self.begin(entry, base, tips)).is_ok()
                });
            if recorded {
                confirmed.push(entry);
            } else {
                open = open.or(Some(entry));
            }
        }
        (confirmed, open)
    }

    /// Take the entry of a start away that the ledger holds, where nothing needs it any more: no
    /// resumption that is pending, no start of its working tree before it that is still open, and for one
    /// with no commit no continuation, a start of that tree having been recorded since. It explains that
    /// earlier start's place in the ledger, and one whose session never runs again would keep every later
    /// entry: past [`EXPLAINING`] entries it goes all the same. The earlier start is then not recorded
    /// any more, nothing it judges passes, and it says why.
    fn done(&self, entry: &Entry, confirmed: &[&Who]) {
        let Some(held) = &self.held else {
            return;
        };
        let open_before = self.listed.entries.len() <= EXPLAINING
            && (self.listed.entries.iter())
                .take_while(|listed| listed.seq < entry.seq)
                .any(|listed| {
                    listed.who.worktree == entry.who.worktree && !confirmed.contains(&&listed.who)
                });
        let barrier = matches!(entry.kind, Kind::Empty { .. })
            && entry.from().is_none_or(|from| {
                let range = (from, u64::MAX);
                crate::ledger::start_between(self.own, "", &entry.who.worktree, range) != Ok(true)
            });
        if !open_before && !barrier && !self.no_first_record() && !entry.needed(self.at) {
            let _ = held.remove(&entry.repository, &entry.who);
        }
    }
}

impl Session {
    /// The entry of a session that goes on with a conversation, whose verified base could not be
    /// recorded: retained as a start of its own.
    fn entry_of(&self, at: &At, place: &Place, base: &Base) -> Option<Entry> {
        let (repository, who) = self.beginning_at(place)?;
        let resumptions = pending::resumptions(at, &repository, &who.worktree);
        Some(Entry {
            seq: 0,
            repository,
            who,
            kind: kind_of(base),
            proposal: self.begin.first.proposal.clone(),
            alone: self.begin.first.alone,
            before: pending::before(&place.own),
            earlier: Vec::new(),
            pending: resumptions.map(|all| all.into_iter().map(|(session, _)| session).collect()),
        })
    }

    /// Record this session's start in the project's ledger, and with it the first record of the project
    /// where that has none: in one step that no other hook is in the middle of. The project lock, the
    /// lock of the starts that are not recorded, the write turn of the state directory and the ledger's
    /// lock are taken in that order; under them the note of a pending resumption is looked at again, the
    /// starts that are not confirmed are recorded in the order they began in, this one last, and the
    /// ledger is read back; then the state is saved and what is confirmed is taken away, still in the
    /// write turn (Vesper's answers 34, point 2, and 53, point 1).
    ///
    /// `Ok(Ok(first))`: the ledger holds the start; `first`: this wrote the project's first record.
    /// `Ok(Err(why))`: it is not confirmed, for this reason, and what is known of it stays retained where
    /// that could be done. `Err`: a pending resumption is not completed by this hook.
    pub(super) fn commits(
        &mut self,
        work: &Work,
        turn: &Turn,
        deadline: Deadline,
    ) -> Result<Committed, Hold> {
        let going_on = self.resuming.is_some();
        let writable = turn.writable();
        let opened = if writable.is_some() {
            None
        } else {
            self.note_directory().ok()
        };
        let Some(at) = (writable.as_ref().map(Writable::at)).or(opened.as_deref()) else {
            return self
                .missed("the hooks' state directory could not be opened".to_owned())
                .map(Err);
        };
        let guarded = match self.guarded(work, at, writable.as_ref(), deadline)? {
            Ok(guarded) => guarded,
            Err(why) => return Ok(Err(why)),
        };
        let mine = Who::of(&self.file, &tree_instance(&work.place));
        let none_before = guarded.no_first_record();
        let (confirmed, open) = guarded.others(self, mine.as_ref());
        let first = guarded.no_first_record();
        let entry = match &self.begin.entry {
            Some(entry) => Some(entry.clone()),
            // (nothing was retained as it began: the note, or the ledger, said that it did)
            None if work.fresh => {
                (self.entry_of(at, &work.place, &work.project.base)).map(|entry| Entry {
                    before: Before::Unread,
                    ..entry
                })
            }
            None => None,
        };
        let committed = match (open, &entry) {
            (Some(open), _) if first => Err(format!(
                "a start of this project before it was never recorded, so the project has no first record, and none is made of what is there now. {}",
                given_up(&self.entry_file(open))
            )),
            (_, Some(entry)) => {
                let base = match &entry.kind {
                    Kind::Start { base } => Some(base.as_str()),
                    Kind::Empty { .. } | Kind::Unresolved { .. } => None,
                };
                guarded.begin(entry, base, self.begin.tips.clone())
            }
            (_, None) => Ok(false),
        };
        let first = match committed {
            // (it can be the one that a start before this one proposed: it is said where it names the same
            // commit)
            Ok(first) => first || (none_before && Self::first_record_is(work)),
            Err(why) => {
                let (held, listed) = (guarded.held.as_ref(), &guarded.listed);
                return self.kept_for_later(work, at, held, listed, why).map(Err);
            }
        };
        self.begin.went_on |= going_on;
        let saved = writable
            .as_ref()
            .is_some_and(|writable| self.keep_held(writable).is_ok());
        let mut recorded: Vec<&Who> = confirmed.iter().map(|entry| &entry.who).collect();
        recorded.extend(mine.as_ref());
        for entry in confirmed {
            guarded.done(entry, &recorded);
        }
        // (the start stays retained as long as no state of its session holds its base)
        if let Some(entry) = self.begin.entry.as_ref().filter(|_| saved) {
            guarded.done(entry, &recorded);
        }
        Ok(Ok(first))
    }

    /// Whether the project's first record names the commit this session starts from.
    fn first_record_is(work: &Work) -> bool {
        let Ok(Some(first)) = crate::ledger::first_baseline(&work.place.own) else {
            return false;
        };
        matches!(&work.project.base, Base::Commit(id) if first.head.as_ref() == Some(id))
    }

    /// This hook could not take a lock, for `why`: where it goes on with a conversation it is held, and it
    /// leaves no mark (Vesper's answer 34, point 2).
    fn missed(&self, why: String) -> Result<String, Hold> {
        if self.resuming.is_some() {
            Err(Hold::unverified_base())
        } else {
            Ok(why)
        }
    }

    /// The locks of [`Session::commits`] but for the ledger's, in the open state directory `at`, and what
    /// is looked at again under them. `Ok(Err(why))` and `Err`: as there.
    fn guarded<'a>(
        &mut self,
        work: &'a Work,
        at: &'a At,
        writable: Option<&Writable>,
        deadline: Deadline,
    ) -> Result<Result<Guarded<'a>, String>, Hold> {
        let own = &work.place.own;
        let project = own_directory(own).and_then(|()| {
            // (its holder can be waiting for the lock of the starts that are not recorded)
            crate::policy_record::lock(own, store_wait(deadline))
        });
        let held = match pending::hold(&self.dir, Some(at), self.retains(), store_wait(deadline)) {
            Ok(held) => Some(held),
            Err(Unusable::Absent(_)) => None,
            Err(why) => return self.missed(self.unusable_words(&why)).map(Err),
        };
        let repository = Repository::of(&work.place);
        let listed = match (&held, &repository) {
            (Some(held), Some(repository)) => match held.list(repository) {
                Ok(listed) => listed,
                Err(why) => return self.missed(self.unusable_words(&why)).map(Err),
            },
            _ => Listed::default(),
        };
        // (what this hook knows of its start by now is retained before anything else can fail, but for a
        // commit that is the one the files named: the entry that stands says that)
        if let (Some(held), Some(entry)) = (&held, &mut self.begin.entry)
            && !(listed.of(&entry.who)).is_some_and(|there| there.says(entry))
            && held
                .publish(entry, &listed, self.begin.tips.as_deref())
                .is_ok()
            && self.begin.kept == Kept::No
        {
            self.begin.kept = Kept::Now;
        }
        let turn = match at.write_turn(write_wait(deadline)) {
            Ok(Some(turn)) => turn,
            Ok(None) => {
                let why = no_locks(&self.dir, "a directory cannot be locked there");
                return self.missed(why).map(Err);
            }
            Err(why) => return self.missed(why).map(Err),
        };
        if held.is_none() && !matches!(pending::directory(&self.dir, Some(at)), Ok(None)) {
            let why = "another hook made the directory of the starts that are not recorded yet meanwhile, and this one had not looked in it";
            return self.missed(why.to_owned()).map(Err);
        }
        // (in a directory that was moved the state is not saved, and what this hook fixed still holds)
        let admitted = writable
            .filter(|_| at.still_named())
            .map(|writable| self.admits(writable));
        if let Some(Err(why)) = admitted {
            return self.missed(why).map(Err);
        }
        self.note_as_read(at)?;
        // (beside a history that cannot be used nothing is recorded: the caller says why)
        if let Some(why) = super::history_lost(own) {
            return Ok(Err(why.text));
        }
        match project {
            Ok(project) => Ok(Ok(Guarded {
                _turn: turn,
                at,
                held,
                listed,
                own,
                project,
                deadline,
            })),
            Err(why) => (self.kept_for_later(work, at, held.as_ref(), &listed, why)).map(Err),
        }
    }

    /// The start could not be recorded, for `why`: where nothing of it is retained yet (it goes on with a
    /// conversation) it is retained now, or the resumption stays pending.
    fn kept_for_later(
        &mut self,
        work: &Work,
        at: &At,
        held: Option<&Held>,
        listed: &Listed,
        why: String,
    ) -> Result<String, Hold> {
        if self.resuming.is_none() {
            return Ok(why);
        }
        if self.begin.entry.is_none()
            && let Some(mut entry) = self.entry_of(at, &work.place, &work.project.base)
            && self.retains()
            && held.is_some_and(|held| {
                held.publish(&mut entry, listed, self.begin.tips.as_deref())
                    .is_ok()
            })
        {
            self.begin.entry = Some(entry);
            self.begin.kept = Kept::Now;
        }
        if self.is_retained() {
            Ok(why)
        } else {
            Err(Hold::unverified_base())
        }
    }

    /// `Err` with the hold where the note of the resumption that this hook would complete is not the one
    /// it read, in the open directory `at`, whose write turn it has: another, or one that cannot be read;
    /// or where another hook was held since and this one found no earlier start: "none" does not answer a
    /// look-up that failed.
    fn note_as_read(&self, at: &At) -> Result<(), Hold> {
        let Some(mine) = &self.resuming else {
            return Ok(());
        };
        match resuming_in(at, &self.file) {
            Ok(Some(now)) if now.target == mine.target => {
                if self.no_candidate && now.phase == ResumePhase::Held {
                    Err(Hold::unverified_base())
                } else {
                    Ok(())
                }
            }
            // (one that was taken away says nothing of another hook, and this one goes on by what it fixed)
            Ok(None) => Ok(()),
            Ok(Some(_)) | Err(_) => Err(Hold::unverified_base()),
        }
    }

    /// Whether this hook may retain what it knows of its start: it has the session's lock.
    fn retains(&self) -> bool {
        self.begin.owns == Owns::Yes
    }

    /// Why the start of a session that is `fresh` is neither in the ledger nor retained, where that is so:
    /// its base is not saved either then, as it would be known nowhere else, and the session's next hook
    /// is its first again.
    pub(super) fn lost(&self, fresh: bool) -> Option<String> {
        let why = self.begin.unconfirmed.as_ref();
        why.filter(|_| fresh && !self.is_retained())
            .map(|why| format!("its start is not recorded in the project's ledger: {why}"))
    }

    /// Whether an earlier hook of this session retained its start, and it is not confirmed since.
    pub(super) const fn was_retained(&self) -> bool {
        matches!(self.begin.kept, Kept::Earlier)
    }

    /// Whether what this hook knows of its start is retained in a file.
    pub(super) const fn is_retained(&self) -> bool {
        matches!(self.begin.kept, Kept::Earlier | Kept::Now)
    }

    /// For a session whose project is recorded: where its start is still retained, or the project has no
    /// first record, have the ledger hold what is missing ([`Session::commits`]). Why not, where it does
    /// not, is in [`Beginning::unconfirmed`].
    pub(super) fn finishes(
        &mut self,
        work: &Work,
        turn: &Turn,
        deadline: Deadline,
    ) -> Result<bool, Hold> {
        let Some((repository, who)) = self.beginning_at(&work.place) else {
            return Ok(false);
        };
        let at = self.note_directory().ok();
        let stands = pending::stands(&self.dir, &repository, &who);
        let first = matches!(crate::ledger::first_baseline(&work.place.own), Ok(None));
        if matches!(stands, Ok(false))
            && (!first || matches!(pending::directory(&self.dir, None), Ok(None)))
        {
            return Ok(false);
        }
        let read =
            pending::hold(&self.dir, at.as_deref(), false, store_wait(deadline)).and_then(|held| {
                let listed = held.list(&repository)?;
                let tips = listed.of(&who).map_or(Ok(None), |own| held.tips(own));
                Ok((listed, tips.map_err(Unusable::Unknown)?))
            });
        let (listed, tips) = match read {
            Ok(read) => read,
            Err(why) => {
                self.begin.unconfirmed = Some(self.unusable_words(&why));
                return Ok(false);
            }
        };
        let mut entry = listed.of(&who).cloned();
        // (the hook that read the base saved it, and could not retain it as well)
        if let Some(entry) = &mut entry
            && matches!(entry.kind, Kind::Unresolved { .. })
        {
            entry.kind = kind_of(&work.project.base);
        }
        self.begin.others = (listed.entries.into_iter())
            .filter(|entry| entry.who != who)
            .collect();
        match entry.as_ref().map(|entry| &entry.kind) {
            None if self.begin.others.is_empty() => return Ok(false),
            // (it stays for others alone)
            Some(Kind::Empty { .. }) if !first => return Ok(false),
            None | Some(Kind::Empty { .. }) => {}
            Some(Kind::Start { base }) if work.project.base == Base::Commit(base.clone()) => {}
            Some(Kind::Start { .. } | Kind::Unresolved { .. }) => {
                let file = entry
                    .as_ref()
                    .map(|entry| self.entry_file(entry))
                    .unwrap_or_default();
                self.begin.unconfirmed = Some(format!(
                    "what is kept of its start names another commit than this session's state does. {}",
                    given_up(&file)
                ));
                return Ok(false);
            }
        }
        if entry.is_some() {
            self.begin.kept = Kept::Earlier;
        }
        (self.begin.entry, self.begin.tips) = (entry, tips);
        self.settle(&work.place, deadline);
        match self.commits(work, turn, deadline)? {
            Ok(first) => Ok(first),
            Err(why) => {
                self.begin.unconfirmed = Some(why);
                Ok(false)
            }
        }
    }

    /// Before a stop that completed a resumption publishes anything: look at the note once more, where
    /// one still stands because the state could not be saved, and keep every other hook of the session
    /// from changing it until what is given back is dropped. `Err`: another hook was held meanwhile.
    pub(super) fn last_look(&self, deadline: Deadline) -> Result<Option<Look>, Hold> {
        if !self.begin.went_on || self.resuming.is_none() {
            return Ok(None);
        }
        let at = self.note_directory().map_err(|_| Hold::unverified_base())?;
        let Ok(Some(turn)) = at.write_turn(super::ADVICE_LOCK_WAIT.min(deadline.left())) else {
            return Err(Hold::unverified_base());
        };
        self.note_as_read(&at)?;
        Ok(Some((at, turn)))
    }

    /// The commits of a session found again by its own start: none can be told to be its own, and the
    /// project's first record says which are judged ([`Tips::Stateless`]).
    pub(super) fn list_lost(project: &Project) -> Option<Tips> {
        (project.no_baseline.as_deref() == Some(LIST_LOST)).then_some(Tips::Stateless)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    /// A session with no state, in a state directory of the test, which works in the turn `owns`; the
    /// place of a project beside it, whose Git directory is there; and its first hook.
    fn begun(scratch: &deep_diff_forge_testkit::Scratch, owns: Owns) -> (Session, Place, Input) {
        let (dir, top) = (scratch.join("hooks"), scratch.join("repo"));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir_all(top.join(".git")).unwrap();
        let mut session = Session::in_memory();
        session.file = dir.join(format!("session-{}.json", "a".repeat(32)));
        session.dir = dir;
        session.begin.owns = owns;
        let place = Place {
            own: top.join(".git/deep-diff-forge"),
            common: top.join(".git"),
            git_dir: top.join(".git"),
            id: super::super::identity(&top.join(".git")).unwrap(),
            top: top.clone(),
        };
        let input = Input {
            session: "s".to_owned(),
            cwd: top.to_string_lossy().into_owned(),
            stop_hook_active: false,
            source: "startup".to_owned(),
        };
        (session, place, input)
    }

    /// Vesper's answer 34, point 1: on a file system without locks no start is begun. The hook says so in
    /// the words of that answer, the session's stops are held, and nothing is written: no directory of the
    /// starts, no ledger. The same session with its lock retains its start; and where the lock cannot be
    /// taken for another cause nothing is retained either, and nothing is held for that.
    #[test]
    fn nothing_is_begun_where_the_locks_are_not_supported() {
        let deadline = Deadline::after(Duration::from_secs(60));
        for owns in [Owns::NoLocks, Owns::Yes, Owns::Unlocked, Owns::No] {
            let scratch = deep_diff_forge_testkit::Scratch::new("begin-locks");
            let (mut session, place, input) = begun(&scratch, owns);
            let opened = session
                .opens(&input, &place, deadline)
                .map_err(|why| why.text);
            let there: Vec<PathBuf> = (std::fs::read_dir(&session.dir).unwrap())
                .map(|entry| entry.unwrap().file_name().into())
                .collect();
            let retained = owns == Owns::Yes;
            assert_eq!(session.is_retained(), retained, "{owns:?}");
            let expected = [PathBuf::from("pending")];
            assert_eq!(there, expected[..usize::from(retained)], "{owns:?}");
            assert!(!place.own.exists(), "{owns:?}: A LEDGER");
            assert_eq!(
                session.not_barred().is_err(),
                owns == Owns::NoLocks,
                "{owns:?}"
            );
            if owns == Owns::NoLocks {
                let said = opened.unwrap_err();
                assert!(
                    said.contains("does not support the locks DDF needs to initialize this session (")
                        && said.ends_with("). No new session base or ledger start was recorded by this initialization."),
                    "OTHER WORDS: {said}"
                );
            } else {
                assert_eq!(opened, Ok(()), "{owns:?}");
            }
        }
    }

    /// K7 of Vesper's answer 53: what a resumption found of an earlier start is looked at again in the
    /// write turn its completion is made in. Where it found none and another hook of the session was held
    /// since, it completes nothing, and no ledger is begun; where it found one that is verified, a mark
    /// made since does not undo that; and with no mark it completes.
    #[test]
    fn a_hook_held_since_the_look_up_is_not_passed_over() {
        use super::super::{Resuming, Untargeted};
        let deadline = Deadline::after(Duration::from_secs(60));
        for (earlier, held) in [(false, false), (false, true), (true, true)] {
            let what = format!("an earlier start {earlier}, held since {held}");
            let scratch = deep_diff_forge_testkit::Scratch::new("begin-held-since");
            let (mut session, place, _) = begun(&scratch, Owns::Yes);
            let note = |phase| Resuming {
                phase,
                target: Err(Untargeted::StateUnread),
            };
            let now = if held {
                ResumePhase::Held
            } else {
                ResumePhase::Begun
            };
            let text = note(now).text(&session.file);
            std::fs::write(session.file.with_extension("resuming"), text).unwrap();
            session.resuming = Some(note(ResumePhase::Begun));
            session.no_candidate = !earlier;
            session.begin.first.alone = true;
            let ledger = place.own.join("ledger.jsonl");
            let project = Project {
                top: place.top.to_string_lossy().into_owned(),
                id: place.id.clone(),
                base: Base::Commit("a".repeat(40)),
                tips_sha256: String::new(),
                tips_count: 0,
                no_baseline: None,
                by_start: true,
            };
            let work = Work {
                place,
                project,
                fresh: true,
            };
            let done = session.commits(&work, &Turn::Unlockable("t".to_owned()), deadline);
            let written = std::fs::read_to_string(&ledger).unwrap_or_default();
            if held && !earlier {
                assert!(done.is_err(), "{what}: COMPLETED");
                assert_eq!(written, "", "{what}: A LEDGER");
            } else {
                let done = done.map_err(|hold| hold.stop_words());
                assert_eq!(done, Ok(Ok(false)), "{what}");
                assert_eq!(
                    written.matches("\"kind\":\"start\"").count(),
                    1,
                    "{what}: {written}"
                );
            }
        }
    }

    /// The last look of a stop that completed a resumption: a hook that was held since is seen where no
    /// earlier start was found, and from the look on no other hook can write its mark until the stop lets
    /// the turn go.
    #[test]
    fn the_last_look_sees_a_hold_and_keeps_the_turn() {
        use super::super::{Resuming, Untargeted};
        let deadline = Deadline::after(Duration::from_secs(60));
        for (none, phase) in [
            (true, ResumePhase::Begun),
            (true, ResumePhase::Held),
            (false, ResumePhase::Held),
        ] {
            let what = format!("no earlier start {none}, {phase:?}");
            let scratch = deep_diff_forge_testkit::Scratch::new("begin-last-look");
            let (mut session, _, _) = begun(&scratch, Owns::Yes);
            let note = |phase| Resuming {
                phase,
                target: Err(Untargeted::StateUnread),
            };
            let held = phase == ResumePhase::Held;
            let text = note(phase).text(&session.file);
            std::fs::write(session.file.with_extension("resuming"), text).unwrap();
            session.resuming = Some(note(ResumePhase::Begun));
            (session.no_candidate, session.begin.went_on) = (none, true);
            let look = session.last_look(deadline);
            assert_eq!(look.is_err(), none && held, "{what}");
            let Ok(look) = look else {
                continue;
            };
            assert!(look.is_some(), "{what}: NO LOOK");
            let other = At::open(session.file.parent().unwrap(), false).unwrap();
            let turn = || {
                other
                    .write_turn(Duration::ZERO)
                    .is_ok_and(|turn| turn.is_some())
            };
            assert!(!turn(), "{what}: ANOTHER HOOK HAS THE TURN");
            drop(look);
            assert!(turn(), "{what}: (control) the turn is free after");
        }
    }
}
