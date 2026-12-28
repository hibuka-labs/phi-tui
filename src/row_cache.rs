//! Per-line rendered-row cache: row counts, prefix sums, window location.
//!
//! Mechanism only — what a "row" IS stays with the owner (phi-tui is
//! style-token agnostic). Each line's rendered rows may be dropped and
//! re-filled on demand; the row COUNT is recorded even then, so visual
//! offsets never drift and the scroll window stays exact (design §5.2).
//! Eviction (LRU) rides the budget API.

use std::ops::Range;

/// Cached rendered rows for a sequence of logical lines.
pub struct RowCache<R> {
    /// Cached rows per line; `None` = never built or evicted (re-fill on
    /// demand through `rows_at` + `set_rows`).
    entries: Vec<Option<Vec<R>>>,
    /// Rows each line occupies — kept even when `entries` is `None`.
    row_counts: Vec<usize>,
    /// `prefix[i]` = total rows before line `i`; `prefix.len() == lines + 1`.
    prefix: Vec<usize>,
    /// LRU clock: last touch per line (eviction pick order).
    touched: Vec<u64>,
    clock: u64,
    /// Max cached visual rows (sum of `Some` entries' rows).
    budget_rows: usize,
    /// Current sum of `Some` entries' rows.
    cached_rows: usize,
}

impl<R> Default for RowCache<R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R> RowCache<R> {
    /// An unbounded cache (no eviction; `evict_to_budget` is a no-op).
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            row_counts: Vec::new(),
            prefix: vec![0],
            touched: Vec::new(),
            clock: 0,
            budget_rows: usize::MAX,
            cached_rows: 0,
        }
    }

    /// A cache holding at most `budget_rows` cached visual rows; the least
    /// recently touched line outside the keep window is dropped first.
    pub fn with_budget(budget_rows: usize) -> Self {
        Self {
            budget_rows,
            ..Self::new()
        }
    }

    pub fn line_count(&self) -> usize {
        self.entries.len()
    }

    /// One line's recorded visual-row count — its rows need not be cached
    /// (eviction keeps counts; offsets never move). The renderer uses this
    /// to detect a re-fill that would re-slice the prefix under the visual
    /// map (2026-12-08 selection row-shift).
    pub fn line_row_count(&self, line: usize) -> Option<usize> {
        self.row_counts.get(line).copied()
    }

    /// Total visual rows across all lines (cached or not).
    pub fn total_rows(&self) -> usize {
        *self.prefix.last().expect("prefix is never empty")
    }

    /// Cached visual rows right now (test/eviction accounting).
    pub fn cached_rows(&self) -> usize {
        self.cached_rows
    }

    /// Change the budget (eviction trims on the next `evict_to_budget`).
    pub fn set_budget(&mut self, budget_rows: usize) {
        self.budget_rows = budget_rows;
    }

    /// Set or replace one line's rows. Appending (`line == line_count`) or
    /// replacing in place. A replace MAY change the row count: an in-place
    /// edit re-wraps, or a tool settle swaps the line's detail block (a
    /// `write_file` overwrite trades a folded preview for a full diff), and
    /// the prefix re-slices so every offset follows. What may NOT move
    /// underneath the cache is the LINE SEQUENCE — a splice that shifts
    /// indices belongs to `clear`/`drain_front`, not here.
    pub fn set_rows(&mut self, line: usize, rows: Vec<R>) {
        let n = rows.len();
        if line == self.entries.len() {
            self.entries.push(Some(rows));
            self.row_counts.push(n);
            self.touched.push(self.clock);
            let last = self.total_rows();
            self.prefix.push(last + n);
            self.cached_rows += n;
        } else {
            debug_assert!(
                line < self.entries.len(),
                "set_rows only appends or replaces"
            );
            if let Some(old) = self.entries[line].take() {
                self.cached_rows -= old.len();
            }
            self.entries[line] = Some(rows);
            self.row_counts[line] = n;
            self.cached_rows += n;
            self.rebuild_prefix_from(line);
        }
        self.touch(line);
    }

    /// Append a fresh line at the tail.
    pub fn push_line(&mut self, rows: Vec<R>) {
        let at = self.entries.len();
        self.set_rows(at, rows);
    }

    /// Drop all cached rows but KEEP counts — offsets stay valid and the
    /// owner re-fills on demand. (Full invalidation: width/mode change.)
    pub fn drop_rows(&mut self) {
        for e in &mut self.entries {
            *e = None;
        }
        self.cached_rows = 0;
    }

    /// Forget everything, counts included (structural splice: the line
    /// sequence itself moved).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.row_counts.clear();
        self.prefix = vec![0];
        self.touched.clear();
        self.cached_rows = 0;
    }

    /// Keep lines `[0..n)`, dropping any beyond — a transcript shrink at the
    /// tail leaves stale lines whose counts would inflate `total_rows` and
    /// desync the visual map (2026-12-26 map/cache drift: `rebuild_head` filled
    /// `0..transcript.len()` but never dropped the tail). The kept prefix is
    /// untouched, so warm rows survive; `prefix` and `cached_rows` follow.
    pub fn truncate(&mut self, n: usize) {
        if n >= self.entries.len() {
            return;
        }
        for rows in self.entries[n..].iter().flatten() {
            self.cached_rows -= rows.len();
        }
        self.entries.truncate(n);
        self.row_counts.truncate(n);
        self.touched.truncate(n);
        self.prefix.truncate(n + 1);
    }

    /// The line's cached rows, if present. Does NOT touch the LRU clock —
    /// only `touch` does, so a look-see cannot pin a line in the cache.
    pub fn rows_at(&self, line: usize) -> Option<&[R]> {
        self.entries.get(line).and_then(|o| o.as_deref())
    }

    pub fn row_count(&self, line: usize) -> usize {
        self.row_counts.get(line).copied().unwrap_or(0)
    }

    /// Mark a line as just used (materialized or filled).
    pub fn touch(&mut self, line: usize) {
        self.clock += 1;
        if let Some(t) = self.touched.get_mut(line) {
            *t = self.clock;
        }
    }

    /// Map a visual row to `(line, offset-in-line)`. Never panics: an
    /// out-of-range row clamps to the last row of the last line, and a
    /// zero-row line maps to itself at offset 0.
    pub fn locate(&self, visual_row: usize) -> (usize, usize) {
        if self.entries.is_empty() {
            return (0, 0);
        }
        let mut lo = 0usize;
        let mut hi = self.entries.len();
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if self.prefix[mid] <= visual_row {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let off = visual_row.saturating_sub(self.prefix[lo]);
        (lo, off.min(self.row_count(lo).saturating_sub(1)))
    }

    /// Visual rows covered by a line range `[start, end)`.
    pub fn rows_in(&self, lines: Range<usize>) -> Range<usize> {
        let start = self
            .prefix
            .get(lines.start)
            .copied()
            .unwrap_or_else(|| self.total_rows());
        let end = self
            .prefix
            .get(lines.end)
            .copied()
            .unwrap_or_else(|| self.total_rows());
        start..end
    }

    /// Evict LRU cached lines OUTSIDE `keep` until `cached_rows <= budget`.
    /// Counts and offsets are untouched — eviction can never move the
    /// reader (design §5.2).
    pub fn evict_to_budget(&mut self, keep: Range<usize>) {
        while self.cached_rows > self.budget_rows {
            let victim = (0..self.entries.len())
                .filter(|i| !keep.contains(i))
                .filter(|i| self.entries[*i].is_some())
                .min_by_key(|i| self.touched[*i]);
            match victim {
                Some(v) => self.evict_line(v),
                None => break,
            }
        }
    }

    /// Drop one line's cached rows (its count stands — offsets never move).
    /// The dirty channel names edited rows; the walk re-fills them.
    pub fn drop_line(&mut self, line: usize) {
        self.evict_line(line);
    }

    fn evict_line(&mut self, line: usize) {
        // Out of range is a no-op: a dirty mark can name a row that has no
        // cache entry yet (settled in the same batch that appended it).
        if let Some(slot) = self.entries.get_mut(line)
            && let Some(rows) = slot.take()
        {
            self.cached_rows -= rows.len();
        }
    }

    fn rebuild_prefix_from(&mut self, line: usize) {
        self.prefix.truncate(line + 1);
        for i in line..self.row_counts.len() {
            let base = self.prefix[i];
            self.prefix.push(base + self.row_counts[i]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_maps_visual_rows_to_lines() {
        let mut c: RowCache<&'static str> = RowCache::new();
        c.push_line(vec!["a0", "a1"]); // rows 0..2
        c.push_line(vec!["b0"]); // rows 2..3
        c.push_line(vec!["c0", "c1", "c2"]); // rows 3..6
        assert_eq!(c.total_rows(), 6);
        assert_eq!(c.locate(0), (0, 0));
        assert_eq!(c.locate(1), (0, 1));
        assert_eq!(c.locate(2), (1, 0));
        assert_eq!(c.locate(4), (2, 1));
        assert_eq!(c.locate(99), (2, 2), "out of range clamps to last row");
    }

    #[test]
    fn drop_rows_keeps_offsets() {
        let mut c: RowCache<&'static str> = RowCache::new();
        c.push_line(vec!["a0", "a1"]);
        c.push_line(vec!["b0"]);
        c.drop_rows();
        assert_eq!(c.total_rows(), 3, "counts survive eviction");
        assert_eq!(c.locate(2), (1, 0));
        assert!(c.rows_at(0).is_none(), "content is gone");
    }

    #[test]
    fn rows_in_sums_ranges() {
        let mut c: RowCache<&'static str> = RowCache::new();
        c.push_line(vec!["a0", "a1"]);
        c.push_line(vec!["b0"]);
        assert_eq!(c.rows_in(0..2), 0..3);
        assert_eq!(c.rows_in(1..1), 2..2);
    }

    #[test]
    fn locate_skips_zero_row_lines() {
        // A hidden process row occupies no visual rows: the bisect must land
        // on the next real row, not on the empty line.
        let mut c: RowCache<&'static str> = RowCache::new();
        c.push_line(vec!["a0", "a1"]);
        c.push_line(vec![]); // hidden
        c.push_line(vec!["c0"]);
        assert_eq!(c.total_rows(), 3);
        assert_eq!(c.locate(2), (2, 0), "row 2 is C's, not the empty line's");
        assert_eq!(c.locate(0), (0, 0));
    }

    #[test]
    fn replacement_keeps_count_in_sync() {
        let mut c: RowCache<&'static str> = RowCache::new();
        c.push_line(vec!["a0", "a1"]);
        c.set_rows(0, vec!["x0", "x1"]);
        assert_eq!(c.total_rows(), 2);
        assert_eq!(c.rows_at(0), Some(&["x0", "x1"][..]));
        assert_eq!(c.cached_rows(), 2);
    }

    /// protects: an in-place edit may re-render its line into a DIFFERENT
    /// number of rows — a wrap grows, or a tool settle swaps a folded block
    /// for a full diff. The prefix re-slices and the offsets follow.
    /// fails_when: the replace asserts on the row-count change (the assert
    /// that panicked every draw after a `write_file` overwrite settle —
    /// session 20261202_e83f6cd8, 758 caught draw panics).
    #[test]
    fn a_replace_may_change_the_row_count() {
        let mut c: RowCache<&'static str> = RowCache::new();
        c.push_line(vec!["a"]); // rows 0..1
        c.push_line(vec!["b0", "b1"]); // rows 1..3
        // Grow: the re-render wraps into three rows.
        c.set_rows(0, vec!["a0", "a1", "a2"]);
        assert_eq!(c.total_rows(), 5);
        assert_eq!(c.locate(2), (0, 2));
        assert_eq!(c.locate(3), (1, 0), "the neighbor slides down");
        assert_eq!(c.cached_rows(), 5);
        // Shrink: the re-render collapses back to one row.
        c.set_rows(0, vec!["a"]);
        assert_eq!(c.total_rows(), 3);
        assert_eq!(c.locate(0), (0, 0));
        assert_eq!(c.locate(1), (1, 0));
        assert_eq!(c.cached_rows(), 3);
    }

    #[test]
    fn eviction_spares_keep_window_and_keeps_offsets() {
        let mut c: RowCache<String> = RowCache::with_budget(4);
        for i in 0..10 {
            c.push_line(vec![format!("r{i}"); 1]);
        }
        // Push order is touch order: line 0 is LRU, line 9 is MRU.
        c.evict_to_budget(8..10);
        assert!(
            c.rows_at(8).is_some() && c.rows_at(9).is_some(),
            "keep window survives"
        );
        assert!(c.rows_at(0).is_none(), "LRU outside keep evicted");
        assert_eq!(c.total_rows(), 10, "offsets never drift");
    }

    #[test]
    fn eviction_is_ineffective_when_violated() {
        // Negative probe (guard-test-negative-probe): budget 0 with an empty
        // keep window MUST evict everything — a no-op evict_to_budget fails
        // this, so the guard is proven to have teeth.
        let mut c: RowCache<String> = RowCache::with_budget(0);
        for i in 0..5 {
            c.push_line(vec![format!("r{i}")]);
        }
        c.evict_to_budget(0..0);
        assert_eq!(c.cached_rows(), 0);
        assert_eq!(c.total_rows(), 5);
    }

    #[test]
    fn eviction_spares_keep_even_under_heavy_drain() {
        // Negative probe: even a huge budget drain must spare `keep` rows.
        let mut c: RowCache<String> = RowCache::with_budget(2);
        for i in 0..6 {
            c.push_line(vec![format!("r{i}")]);
        }
        c.evict_to_budget(2..5);
        assert!(c.rows_at(2).is_some() && c.rows_at(3).is_some() && c.rows_at(4).is_some());
        assert!(c.rows_at(0).is_none() && c.rows_at(5).is_none());
    }

    #[test]
    fn truncate_drops_stale_tail_lines_on_a_shrink() {
        let mut c: RowCache<&'static str> = RowCache::new();
        c.push_line(vec!["a0", "a1"]); // line 0: 2 rows
        c.push_line(vec!["b0"]); // line 1: 1 row
        c.push_line(vec!["c0", "c1"]); // line 2: 2 rows (stale after a shrink)
        assert_eq!(c.line_count(), 3);
        assert_eq!(c.total_rows(), 5);
        // The transcript shrank to 2 lines; the tail (line 2) is stale and its
        // count must stop inflating total_rows.
        c.truncate(2);
        assert_eq!(c.line_count(), 2, "stale tail dropped");
        assert_eq!(c.total_rows(), 3, "line 2's rows no longer counted");
        assert_eq!(c.rows_at(2), None, "the dropped line is gone");
        assert_eq!(c.rows_at(0), Some(&["a0", "a1"][..]), "warm prefix kept");
    }

    #[test]
    fn truncate_beyond_len_is_a_no_op() {
        let mut c: RowCache<&'static str> = RowCache::new();
        c.push_line(vec!["a0"]);
        c.truncate(5);
        assert_eq!(c.line_count(), 1);
        assert_eq!(c.total_rows(), 1);
    }
}

#[cfg(test)]
mod fuse_api_tests {
    use super::*;

    #[test]
    fn set_budget_trims_on_next_evict() {
        let mut c: RowCache<String> = RowCache::new();
        for i in 0..6 {
            c.push_line(vec![format!("r{i}")]);
        }
        assert_eq!(c.cached_rows(), 6);
        c.set_budget(2);
        c.evict_to_budget(0..0);
        assert_eq!(c.cached_rows(), 2);
    }
}
