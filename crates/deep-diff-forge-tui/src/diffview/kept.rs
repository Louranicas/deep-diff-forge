//! The document's kept answers: stable completed answers for up to [`MAX_KEPT_VIEWS`] views of
//! one review (lane TUI-W4, KI-422; Vesper's answers 0 and 1, binding).
//!
//! A view is the whole key the caller gives (in the cockpit the frame's `Document` and its
//! `Palette`); a table answers only its own view, and only the review it was made for. The
//! tables are bounded four ways: the number of views, the entries of one view
//! ([`KEPT_PAIRS`]), the entries of all views ([`KEPT_ENTRIES`]) and the bytes the tables'
//! arrays allocate, the growth of a table included ([`KEPT_TABLE_BYTES`]). A table is dropped
//! whole, least recently used first, and never the view being kept into while another can go.
//! A pair that does not fit, or whose table cannot grow, is not kept: its answer is the same.
//!
//! The file uses nothing outside `std`, so a measuring program can include it by path.

use std::collections::HashMap;

/// The address of a removed line and of its added pair.
pub(crate) type Pair = (usize, usize);

/// Keep up to 524,288 stable results for pairs with different text. Each needs two patch
/// lines, so a patch within the parser's 1,000,000-line limit cannot fill the table.
/// A library caller can supply a larger review directly. On the measured 64-bit build
/// an entry occupies 24 bytes. With one control byte per bucket and 1,048,576 buckets
/// at the limit, the table occupies about 25 MiB. Further pairs can still hit the thread memo.
pub(crate) const KEPT_PAIRS: usize = 1 << 19;

/// The most views kept at once (Vesper's answer 0: a two-state wrap or layout alternation and
/// the three-theme cycle).
pub(crate) const MAX_KEPT_VIEWS: usize = 4;

/// The most entries of all views together: two parser-maximum views.
pub(crate) const KEPT_ENTRIES: usize = 2 * KEPT_PAIRS;

/// The most bytes the views' arrays may allocate together, a table's growth included: the old
/// array and its replacement are both counted while the table grows (Vesper's answer 1).
pub(crate) const KEPT_TABLE_BYTES: usize = 63 * 1024 * 1024;

/// The bounds of a [`Tables`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    /// The most views.
    pub(crate) views: usize,
    /// The most entries of one view.
    pub(crate) per_view: usize,
    /// The most entries of all views together.
    pub(crate) entries: usize,
    /// The most bytes the views' arrays allocate together, a growth included.
    pub(crate) table_bytes: usize,
}

impl Limits {
    /// The product's bounds.
    pub(crate) const RELEASED: Self = Self {
        views: MAX_KEPT_VIEWS,
        per_view: KEPT_PAIRS,
        entries: KEPT_ENTRIES,
        table_bytes: KEPT_TABLE_BYTES,
    };
}

/// One view's answers and when it was last used.
struct View<K, V> {
    key: K,
    answers: HashMap<Pair, V>,
    used: u64,
}

/// The kept answers of one review's views.
pub(crate) struct Tables<K, V> {
    /// The review the views belong to.
    review: Option<u64>,
    views: Vec<View<K, V>>,
    /// Raised on every use of a view: the order of use, no wall clock.
    clock: u64,
}

impl<K, V> Default for Tables<K, V> {
    fn default() -> Self {
        Self {
            review: None,
            views: Vec::new(),
            clock: 0,
        }
    }
}

impl<K: PartialEq + Copy, V: Copy> Tables<K, V> {
    /// Begins a frame of `review`: when the tables are another review's, every one of them is
    /// dropped now, before the frame asks or keeps anything.
    pub(crate) fn begin(&mut self, review: u64) {
        if self.review != Some(review) {
            *self = Self {
                review: Some(review),
                ..Self::default()
            };
        }
    }

    /// The answer kept for `pair` in the view `key` of `review`. Asking an existing view uses
    /// it, whether the pair is there or not; a view that does not exist is not made.
    pub(crate) fn get(&mut self, review: u64, key: &K, pair: Pair) -> Option<V> {
        if self.review != Some(review) {
            return None;
        }
        let at = self.position(key)?;
        let now = self.tick();
        let view = &mut self.views[at];
        view.used = now;
        view.answers.get(&pair).copied()
    }

    /// Makes `key` the view of `review` used last, keeping no pair (an equal-text pair's claim):
    /// another review's tables are dropped first, and a new view counts toward the bound of
    /// views. Returns the view's place, or `None` when it cannot be made.
    pub(crate) fn claim(&mut self, review: u64, key: &K, limits: Limits) -> Option<usize> {
        self.begin(review);
        let at = if let Some(at) = self.position(key) {
            at
        } else {
            while self.views.len() >= limits.views.max(1) {
                if !self.drop_least_recent(None) {
                    return None;
                }
            }
            if self.views.try_reserve(1).is_err() {
                return None;
            }
            self.views.push(View {
                key: *key,
                answers: HashMap::new(),
                used: 0,
            });
            self.views.len() - 1
        };
        let now = self.tick();
        self.views[at].used = now;
        Some(at)
    }

    /// Keeps `answer` for `pair` in the view `key` of `review`, as [`Self::claim`] makes the
    /// view, when every bound allows it after least recently used other views are dropped
    /// whole; otherwise the pair is not kept.
    pub(crate) fn keep(&mut self, review: u64, key: &K, pair: Pair, answer: V, limits: Limits) {
        let Some(at) = self.claim(review, key, limits) else {
            return;
        };
        if let Some(kept) = self.views[at].answers.get_mut(&pair) {
            *kept = answer;
            return;
        }
        if self.views[at].answers.len() >= limits.per_view {
            return;
        }
        while self.entries() >= limits.entries {
            if !self.drop_least_recent(Some(key)) {
                return;
            }
        }
        let Some(mut at) = self.position(key) else {
            return;
        };
        let answers = &self.views[at].answers;
        if answers.len() == answers.capacity() {
            // The table grows: its replacement array is allocated while every live array,
            // its own old one included, still is.
            let Some(replacement) = next_capacity(answers.capacity()).and_then(array_bytes_of::<V>)
            else {
                return;
            };
            loop {
                let Some(transient) = self
                    .array_bytes()
                    .and_then(|live| live.checked_add(replacement))
                else {
                    return;
                };
                if transient <= limits.table_bytes {
                    break;
                }
                if !self.drop_least_recent(Some(key)) {
                    return;
                }
            }
            let Some(now_at) = self.position(key) else {
                return;
            };
            at = now_at;
            if self.views[at].answers.try_reserve(1).is_err() {
                return;
            }
            // The steady sum again, from the capacities the tables now have.
            loop {
                match self.array_bytes() {
                    Some(steady) if steady <= limits.table_bytes => break,
                    Some(_) if self.drop_least_recent(Some(key)) => {}
                    _ => {
                        self.views.retain(|view| view.key != *key);
                        return;
                    }
                }
            }
            let Some(now_at) = self.position(key) else {
                return;
            };
            at = now_at;
        }
        self.views[at].answers.insert(pair, answer);
    }

    /// The bytes the views' arrays allocate now, from their capacities.
    pub(crate) fn array_bytes(&self) -> Option<usize> {
        self.views.iter().try_fold(0_usize, |sum, view| {
            sum.checked_add(array_bytes_of::<V>(view.answers.capacity())?)
        })
    }

    /// The entries of all views.
    pub(crate) fn entries(&self) -> usize {
        self.views.iter().map(|view| view.answers.len()).sum()
    }

    fn position(&self, key: &K) -> Option<usize> {
        self.views.iter().position(|view| view.key == *key)
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    /// Drops the least recently used view other than `keep` (the first such on a tie); whether
    /// one was dropped.
    fn drop_least_recent(&mut self, keep: Option<&K>) -> bool {
        let least = self
            .views
            .iter()
            .enumerate()
            .filter(|(_, view)| keep != Some(&view.key))
            .min_by_key(|(_, view)| view.used)
            .map(|(at, _)| at);
        least.is_some_and(|at| {
            self.views.remove(at);
            true
        })
    }

    /// The bytes of the tables' objects with [`MAX_KEPT_VIEWS`] views: the list and its views,
    /// their keys and maps, the counters (tests; the arrays are [`Self::array_bytes`]).
    #[cfg(test)]
    pub(crate) fn object_bytes() -> usize {
        std::mem::size_of::<Self>() + MAX_KEPT_VIEWS * std::mem::size_of::<View<K, V>>()
    }

    /// The views, used last first (tests).
    #[cfg(test)]
    pub(crate) fn views(&self) -> Vec<K> {
        let mut views: Vec<&View<K, V>> = self.views.iter().collect();
        views.sort_by_key(|view| std::cmp::Reverse(view.used));
        views.into_iter().map(|view| view.key).collect()
    }

    /// The entries of the view `key` (tests).
    #[cfg(test)]
    pub(crate) fn entries_of(&self, key: &K) -> Option<usize> {
        self.position(key).map(|at| self.views[at].answers.len())
    }

    /// The capacity of the view `key` (tests).
    #[cfg(test)]
    pub(crate) fn capacity_of(&self, key: &K) -> Option<usize> {
        self.position(key)
            .map(|at| self.views[at].answers.capacity())
    }
}

/// The capacity a full table of `capacity` grows to on one more entry, by the standard
/// library's hash table (hashbrown's `capacity_to_buckets` and `bucket_mask_to_capacity`: at
/// least one bucket in eight empty, buckets a power of two, small tables of 4, 8 or 16 buckets);
/// held by `the_growth_rule_is_the_standard_librarys`, which fails when a toolchain changes it.
pub(crate) fn next_capacity(capacity: usize) -> Option<usize> {
    let wanted = capacity.checked_add(1)?;
    let buckets = if wanted < 15 {
        match wanted.max(3) {
            0..4 => 4,
            4..8 => 8,
            _ => 16,
        }
    } else {
        (wanted.checked_mul(8)? / 7).checked_next_power_of_two()?
    };
    Some(if buckets <= 8 {
        buckets - 1
    } else {
        buckets / 8 * 7
    })
}

/// The bytes a table of `capacity` entries of `V` allocates: its buckets' entries rounded up to
/// 16 bytes, one control byte per bucket and one group of 16 control bytes more (hashbrown's
/// `calculate_layout_for`; measured with a counting allocator by the lane: 26,214,416 bytes at
/// capacity 917,504 for a one-byte `V`).
pub(crate) fn array_bytes_of<V>(capacity: usize) -> Option<usize> {
    if capacity == 0 {
        return Some(0);
    }
    let buckets = if capacity < 8 {
        capacity.checked_add(1)?
    } else {
        (capacity / 7).checked_mul(8)?
    };
    let entries = std::mem::size_of::<(Pair, V)>()
        .checked_mul(buckets)?
        .checked_add(15)?
        & !15;
    entries.checked_add(buckets)?.checked_add(16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-byte answer, as the cockpit's.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum A {
        Yes,
        No,
    }

    const SMALL: Limits = Limits {
        views: 4,
        per_view: 8,
        entries: 16,
        table_bytes: usize::MAX,
    };

    fn fill(tables: &mut Tables<u8, A>, view: u8, pairs: std::ops::Range<usize>, limits: Limits) {
        for k in pairs {
            tables.keep(7, &view, (k, k), A::Yes, limits);
        }
    }

    /// Vesper's answer 1, layer 2: the growth rule this file predicts is the standard library's.
    /// Every growth of a table to [`KEPT_PAIRS`] entries is predicted exactly, and at every growth
    /// of two parser-maximum views kept under the released limits the steady sum is the sum of the
    /// tables' actual capacities and the transient sum (the steady sum and the replacement array)
    /// is under the byte ceiling, so both views stay whole. When this member fails, the formula no
    /// longer holds for the toolchain: a new external counting-allocator receipt is owed, and the
    /// constants are reviewed again.
    #[test]
    fn the_growth_rule_is_the_standard_librarys() {
        let mut map: HashMap<Pair, A> = HashMap::new();
        let mut growths = 0;
        for k in 0..KEPT_PAIRS {
            if map.len() == map.capacity() {
                let before = map.capacity();
                let predicted = next_capacity(before).unwrap();
                map.try_reserve(1).unwrap();
                assert_eq!(
                    map.capacity(),
                    predicted,
                    "the hash table grew from {before} to a capacity this file does not predict"
                );
                let (old, new) = (
                    array_bytes_of::<A>(before).unwrap(),
                    array_bytes_of::<A>(predicted).unwrap(),
                );
                assert!(new > old, "a growth that does not grow the array");
                growths += 1;
            }
            map.insert((k, k), A::Yes);
        }
        assert_eq!(map.capacity(), 917_504);
        assert_eq!(
            array_bytes_of::<A>(map.capacity()),
            Some(26_214_416),
            "a full view's array is not the measured 26,214,416 bytes"
        );
        assert_eq!(growths, 19);
        // Two full views and the growth of the second: the measured peak, under the ceiling.
        let full = array_bytes_of::<A>(917_504).unwrap();
        let half = array_bytes_of::<A>(458_752).unwrap();
        assert_eq!(full + half + full, 65_536_048);
        assert!(
            full + half + full <= KEPT_TABLE_BYTES,
            "two parser-maximum views cannot grow under the byte ceiling"
        );
        let mut tables: Tables<u8, A> = Tables::default();
        let mut boundaries = 0;
        for view in [1, 2] {
            for k in 0..KEPT_PAIRS {
                let before = tables.capacity_of(&view).unwrap_or(0);
                let full = tables.entries_of(&view).unwrap_or(0) == before;
                let steady = tables.array_bytes().unwrap();
                let sum: usize = [1, 2]
                    .iter()
                    .filter_map(|key| tables.capacity_of(key))
                    .map(|capacity| array_bytes_of::<A>(capacity).unwrap())
                    .sum();
                assert_eq!(
                    steady, sum,
                    "the steady sum is not the tables' actual capacities"
                );
                tables.keep(7, &view, (k, k), A::Yes, Limits::RELEASED);
                if full && before > 0 {
                    let predicted = next_capacity(before).unwrap();
                    let transient = steady + array_bytes_of::<A>(predicted).unwrap();
                    assert!(
                        transient <= KEPT_TABLE_BYTES,
                        "a growth from {before} needs {transient} bytes, over the ceiling"
                    );
                    assert_eq!(
                        tables.capacity_of(&view),
                        Some(predicted),
                        "the kept table grew from {before} to a capacity this file does not predict"
                    );
                    boundaries += 1;
                }
            }
        }
        assert_eq!(
            (tables.entries_of(&1), tables.entries_of(&2), boundaries),
            (Some(KEPT_PAIRS), Some(KEPT_PAIRS), 36),
            "two parser-maximum views are not both kept whole"
        );
        assert_eq!(tables.array_bytes(), Some(2 * 26_214_416));
    }

    /// Vesper's member 5: the least recently used view goes whole, by a fifth view, by the
    /// entries of all views and by the bytes of all views.
    #[test]
    fn the_least_recently_used_view_goes_whole() {
        let mut tables = Tables::default();
        for view in 1..=4 {
            fill(&mut tables, view, 0..2, SMALL);
        }
        assert_eq!(tables.get(7, &2, (0, 0)), Some(A::Yes));
        fill(&mut tables, 5, 0..2, SMALL);
        assert_eq!(
            tables.views(),
            [5, 2, 4, 3],
            "a fifth view did not drop exactly the least recently used one"
        );
        // The entries of all views: 16 at most.
        let mut tables = Tables::default();
        fill(&mut tables, 1, 0..6, SMALL);
        fill(&mut tables, 2, 0..6, SMALL);
        fill(&mut tables, 3, 0..4, SMALL);
        assert_eq!(tables.get(7, &1, (9, 9)), None);
        fill(&mut tables, 3, 4..5, SMALL);
        assert_eq!(
            tables.views(),
            [3, 1],
            "the entries of all views did not drop the least recently used view"
        );
        assert_eq!(tables.entries(), 11);
        // The bytes of all views: a growth that would pass them drops a view first.
        let bytes = Limits {
            table_bytes: 3 * array_bytes_of::<A>(3).unwrap(),
            ..SMALL
        };
        let mut tables = Tables::default();
        for view in 1..=3 {
            fill(&mut tables, view, 0..3, bytes);
        }
        assert_eq!(
            tables.views(),
            [3, 2, 1],
            "three small views did not fit the bytes"
        );
        fill(&mut tables, 3, 3..4, bytes);
        assert_eq!(
            tables.views(),
            [3],
            "the growth of a view did not drop the least recently used one"
        );
        assert_eq!(tables.capacity_of(&3), Some(7));
    }

    /// Vesper's member 6: no bound is passed by one entry; the next is not kept or drops a whole
    /// other view; cycling many views does not grow what is kept.
    #[test]
    fn no_bound_is_passed() {
        // One view: its own bound.
        let mut tables = Tables::default();
        fill(&mut tables, 1, 0..9, SMALL);
        assert_eq!(
            tables.entries_of(&1),
            Some(8),
            "a view kept past its own bound"
        );
        // The entries of all views with one view left: the pair is not kept.
        let one = Limits {
            entries: 5,
            ..SMALL
        };
        let mut tables = Tables::default();
        fill(&mut tables, 1, 0..6, one);
        assert_eq!(tables.entries(), 5, "the entries of all views passed");
        // The bytes, with one view: it stops growing.
        let small = Limits {
            table_bytes: array_bytes_of::<A>(3).unwrap(),
            ..SMALL
        };
        let mut tables = Tables::default();
        fill(&mut tables, 1, 0..9, small);
        assert_eq!(
            (tables.entries_of(&1), tables.array_bytes()),
            (Some(3), array_bytes_of::<A>(3)),
            "a view grew past the bytes"
        );
        // Four views at most; two hundred widths and the themes cycled: every bound holds.
        let mut tables: Tables<(u16, u8), A> = Tables::default();
        for k in 0..200_u16 {
            for theme in 0..3_u8 {
                for pair in 0..9 {
                    tables.keep(7, &(k, theme), (pair, pair), A::No, SMALL);
                }
                assert!(
                    tables.views().len() <= 4
                        && tables.entries() <= 16
                        && tables.array_bytes().unwrap() <= 4 * array_bytes_of::<A>(14).unwrap(),
                    "a bound was passed at width {k}"
                );
            }
        }
    }

    /// Vesper's member 4, the store's half: another review drops every view at once.
    #[test]
    fn another_review_drops_every_view() {
        let mut tables = Tables::default();
        for view in 1..=3 {
            fill(&mut tables, view, 0..2, SMALL);
        }
        tables.begin(8);
        assert!(
            tables.views().is_empty(),
            "another review's frame began with views kept"
        );
        assert_eq!(tables.get(7, &1, (0, 0)), None);
        fill(&mut tables, 1, 0..2, SMALL);
        tables.keep(9, &1, (0, 0), A::No, SMALL);
        assert_eq!(
            (tables.views(), tables.entries()),
            (vec![1], 1),
            "a keep for another review did not drop every view"
        );
    }
}
