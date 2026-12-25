//! Visual-row mapping: renderer row bookkeeping + block-aware scroll anchoring.
//!
//! A renderer flattens committed [`crate::lines::OutputLine`]s into *visual*
//! rows (markdown expansion, detail blocks, wrapping): one output line can
//! own a whole block of rows, and some rows belong to no output line at all
//! (streaming tail, live panels). `VisualMap` keeps that structure as one
//! aligned pair of arrays and owns the pure mechanics on top of it:
//!
//! - **anchor arithmetic** — re-resolve the window head across reflows while
//!   preserving its offset INSIDE a multi-row block (fold/expand, resize
//!   re-wrap). Resolving to the block's first row instead flings the view a
//!   whole block upward and undoes every one-row scroll-down;
//! - **selection text** — the plain-text twin of each row, for copy.
//!
//! Row content (which rows exist, their styling, their wording) stays with the
//! product renderer; this type only keeps the books. Products push rows in
//! render order and read the mapping back for hit-testing, anchoring and copy.

/// Marker for a visual row that belongs to no committed output line
/// (streaming tail, live panel placeholder). It owns no block bounds and is
/// never a scroll anchor; two adjacent marked rows rejoin at their seam only
/// when the seam says so (so different sources never glue together). Which
/// rows a press may anchor on is the product layer's policy, not this mark's.
pub const UNSELECTABLE: usize = usize::MAX;

/// Where the window head sat inside its block on the previous frame: the
/// owning output line's index plus the head's row offset within that line's
/// visual block (`0` = the block's first row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockAnchor {
    pub output: usize,
    pub intra: usize,
}

/// Translate an output index captured before `moves` into current numbering.
///
/// `moves` are mid-flow removals — ranges spliced out of the output buffer
/// (the plan block's re-paste), each in the numbering current at its splice,
/// chronological (see `crate::transcript::Transcript::take_index_moves`).
/// Rows below a removal shift up by its length; rows inside a removed range
/// map to the boundary — the index their removal opened up, i.e. the line
/// that took their place — so an anchor into vanished content lands on the
/// nearest living content instead of a raw-index jump.
pub fn translate_index(moves: &[std::ops::Range<usize>], idx: usize) -> usize {
    let mut out = idx;
    for m in moves {
        if m.is_empty() {
            continue;
        }
        if out >= m.end {
            out -= m.len();
        } else if out >= m.start {
            out = m.start;
        }
    }
    out
}

/// How a row joins to the previous one in copied plain text. A wrap splits
/// one logical line into several visual rows; copying must rejoin them the
/// way they read on screen, not with a fabricated line break (and not glued
/// into one word where the wrap ate a space).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Seam {
    /// A hard break (a real newline, or a structural row boundary such as a
    /// prefixed diff/payload row): joins with `\n`.
    #[default]
    Break,
    /// A soft wrap that consumed the breaking whitespace: joins with a space.
    Space,
    /// A soft wrap inside a word/character run (a long path, CJK text):
    /// joins with nothing.
    Glue,
}

impl Seam {
    /// The plain-text joiner this seam inserts between two rows.
    pub fn joiner(self) -> &'static str {
        match self {
            Seam::Break => "\n",
            Seam::Space => " ",
            Seam::Glue => "",
        }
    }
}

/// The visual→output mapping one render pass produces.
#[derive(Debug, Default, Clone)]
pub struct VisualMap {
    to_output: Vec<usize>,
    texts: Vec<String>,
    seams: Vec<Seam>,
    /// Display-chrome cells at each row's head (marker/indent columns the row
    /// wears so its text mirrors the display cell-for-cell). Copy drops the
    /// lead — the screen keeps the layout, the clipboard keeps prose.
    leads: Vec<usize>,
}

impl VisualMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(n: usize) -> Self {
        Self {
            to_output: Vec::with_capacity(n),
            texts: Vec::with_capacity(n),
            seams: Vec::with_capacity(n),
            leads: Vec::with_capacity(n),
        }
    }

    /// Append one visual row belonging to committed output line `output_idx`,
    /// starting a fresh row (hard break or structural boundary).
    pub fn push_mapped(&mut self, output_idx: usize, text: String) {
        self.push_seamed(output_idx, text, Seam::Break, 0);
    }

    /// Append one visual row carrying its copy seam (how it joins to the
    /// previous row): [`Seam::Space`] / [`Seam::Glue`] rows are soft-wrap
    /// continuations of the same logical line. `lead` is the row-head display
    /// chrome's cell width (0 for plain rows) — see [`Self::lead_at`].
    pub fn push_seamed(&mut self, output_idx: usize, text: String, seam: Seam, lead: usize) {
        self.to_output.push(output_idx);
        self.texts.push(text);
        self.seams.push(seam);
        self.leads.push(lead);
    }

    /// Append one visual row that belongs to no output line (streaming tail,
    /// live panel placeholder): [`UNSELECTABLE`], no block bounds, never a
    /// scroll anchor. Hard break at the seam — use
    /// [`Self::push_unselectable_seamed`] for soft-wrapped rows so copy
    /// rejoins what the wrap split.
    pub fn push_unselectable(&mut self, text: String) {
        self.push_unselectable_seamed(text, Seam::Break, 0);
    }

    /// [`Self::push_unselectable`] with the row's copy seam (how it joins the
    /// previous row): [`Seam::Space`] / [`Seam::Glue`] rows are soft-wrap
    /// continuations and copy re-joins them without a fabricated break.
    pub fn push_unselectable_seamed(&mut self, text: String, seam: Seam, lead: usize) {
        self.push_seamed(UNSELECTABLE, text, seam, lead);
    }

    pub fn len(&self) -> usize {
        self.texts.len()
    }

    /// Drop rows past `len`. The frame seam reuses one map across frames: the
    /// committed head stands and the per-frame tail re-appends. Clamps at the
    /// current length (a longer `len` is a no-op).
    pub fn truncate(&mut self, len: usize) {
        self.to_output.truncate(len);
        self.texts.truncate(len);
        self.seams.truncate(len);
        self.leads.truncate(len);
    }

    /// The row-head display chrome's cell width (0 for plain rows). Copy
    /// starts at the lead so markers/indent never reach the clipboard.
    pub fn lead_at(&self, visual_idx: usize) -> usize {
        self.leads.get(visual_idx).copied().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.texts.is_empty()
    }

    /// The output index a visual row maps to (`None` out of range).
    pub fn output_at(&self, visual_idx: usize) -> Option<usize> {
        self.to_output.get(visual_idx).copied()
    }

    /// How a visual row joins to its predecessor in copied text
    /// ([`Seam::Break`] out of range or when never recorded).
    pub fn seam_at(&self, visual_idx: usize) -> Seam {
        self.seams.get(visual_idx).copied().unwrap_or_default()
    }

    /// Plain text of every row, in visual order (copy source).
    pub fn texts(&self) -> &[String] {
        &self.texts
    }

    /// The inclusive visual-row span of the output line's block around `row`
    /// (a logical line can expand to many visual rows). `None` for rows with
    /// no output line and out-of-range rows.
    pub fn block_bounds(&self, row: usize) -> Option<(usize, usize)> {
        let out = *self.to_output.get(row)?;
        if out == UNSELECTABLE {
            return None;
        }
        let top = self.to_output[..row]
            .iter()
            .rposition(|&i| i != out)
            .map(|p| p + 1)
            .unwrap_or(0);
        let bottom = self.to_output[row..]
            .iter()
            .position(|&i| i != out)
            .map(|p| row + p - 1)
            .unwrap_or(self.to_output.len() - 1);
        Some((top, bottom))
    }

    /// Capture where the window head sits: its output line + offset inside
    /// that line's visual block. `None` for unselectable heads (streaming
    /// tails, panel placeholders) and out-of-range heads — the caller falls
    /// back to index-holding (right for tail-only growth).
    pub fn anchor_at(&self, head: usize) -> Option<BlockAnchor> {
        let out = *self.to_output.get(head)?;
        if out == UNSELECTABLE {
            return None;
        }
        let block_top = self.to_output[..head]
            .iter()
            .rposition(|&i| i != out)
            .map(|p| p + 1)
            .unwrap_or(0);
        Some(BlockAnchor {
            output: out,
            intra: head - block_top,
        })
    }

    /// Re-resolve a [`BlockAnchor`] against THIS map (the post-reflow one):
    /// same output line, same offset inside its block — clamped when the
    /// block shrank (fold), exact when unchanged (a strict no-op), which is
    /// what keeps one-row scrolls one row long. `None` when the line is gone
    /// or unmapped: the caller falls back to index-holding.
    pub fn resolve_anchor(&self, anchor: BlockAnchor) -> Option<usize> {
        if anchor.output == UNSELECTABLE {
            return None;
        }
        let top = self.to_output.iter().position(|&i| i == anchor.output)?;
        let block_len = self.to_output[top..]
            .iter()
            .take_while(|&i| *i == anchor.output)
            .count();
        Some(top + anchor.intra.min(block_len.saturating_sub(1)))
    }
}

impl BlockAnchor {
    /// Map this anchor through mid-flow removals (see [`translate_index`])
    /// before resolving it against a map built from the mutated buffer: the
    /// anchor was captured in the pre-splice numbering, and rows below a
    /// removal changed index. An anchor whose line was removed resets its
    /// intra offset (the boundary line's block starts fresh).
    pub fn translate(self, moves: &[std::ops::Range<usize>]) -> BlockAnchor {
        let survived = !moves
            .iter()
            .any(|m| !m.is_empty() && m.contains(&self.output));
        BlockAnchor {
            output: translate_index(moves, self.output),
            intra: if survived { self.intra } else { 0 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` rows all belonging to output line `out`, preceded by one row of
    /// output line 0 so the block does not start at the very top.
    fn map_with_block(n: usize, out: usize) -> VisualMap {
        let mut m = VisualMap::new();
        m.push_mapped(0, "lead".into());
        for i in 0..n {
            m.push_mapped(out, format!("block row {i}"));
        }
        m
    }

    #[test]
    fn push_keeps_texts_and_indices_aligned() {
        let mut m = VisualMap::new();
        m.push_mapped(7, "a".into());
        m.push_unselectable("b".into());
        assert_eq!(m.len(), 2);
        assert_eq!(m.output_at(0), Some(7));
        assert_eq!(m.output_at(1), Some(UNSELECTABLE));
        assert_eq!(m.texts(), ["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn truncate_drops_tail_rows_keeps_head() {
        // The frame seam reuses one map across frames: the committed head
        // stands, the per-frame tail is truncated and re-appended.
        let mut m = VisualMap::new();
        m.push_mapped(0, "a".into());
        m.push_mapped(1, "b".into());
        m.push_unselectable("tail".into());
        m.truncate(2);
        assert_eq!(m.len(), 2);
        assert_eq!(m.output_at(0), Some(0));
        assert_eq!(m.output_at(1), Some(1));
        assert_eq!(m.texts(), ["a".to_string(), "b".to_string()]);
        m.truncate(0);
        assert_eq!(m.len(), 0);
        // Truncating past the end is a no-op clamp, never a panic.
        m.push_mapped(0, "x".into());
        m.truncate(99);
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn anchor_resolve_is_noop_on_unchanged_map() {
        let m = map_with_block(5, 1);
        // Head mid-block: lead row + 3 rows into the 5-row block.
        let a = m.anchor_at(4).expect("mid-block head anchors");
        assert_eq!(
            a,
            BlockAnchor {
                output: 1,
                intra: 3
            }
        );
        assert_eq!(m.resolve_anchor(a), Some(4), "unchanged map: strict no-op");
    }

    #[test]
    fn intra_block_offset_survives_reflow() {
        let before = map_with_block(5, 1);
        let a = before.anchor_at(4).expect("anchors"); // intra = 3

        // After an expand: 2 rows grew ABOVE, the block is now 8 rows.
        let mut after = VisualMap::new();
        for i in 0..3 {
            after.push_mapped(0, format!("above {i}"));
        }
        for i in 0..8 {
            after.push_mapped(1, format!("block row {i}"));
        }
        // top = 3, intra = 3 -> head at 6, NOT the block top at 3.
        assert_eq!(after.resolve_anchor(a), Some(6));
    }

    #[test]
    fn resolve_clamps_when_block_shrinks() {
        let before = map_with_block(5, 1);
        let a = before.anchor_at(4).expect("anchors"); // intra = 3

        // Folded: the same output line is now a single summary row.
        let mut after = VisualMap::new();
        after.push_mapped(0, "lead".into());
        after.push_mapped(1, "summary".into());
        assert_eq!(
            after.resolve_anchor(a),
            Some(1),
            "clamps into the 1-row block"
        );
    }

    #[test]
    fn unselectable_rows_never_anchor() {
        let mut m = VisualMap::new();
        m.push_unselectable("tail".into());
        m.push_mapped(3, "real".into());
        assert_eq!(m.anchor_at(0), None);
        assert_eq!(
            m.resolve_anchor(BlockAnchor {
                output: UNSELECTABLE,
                intra: 0
            }),
            None
        );
        // Mapped row still anchors normally.
        assert!(m.anchor_at(1).is_some());
    }

    #[test]
    fn resolve_is_none_when_output_line_disappears() {
        let before = map_with_block(5, 1);
        let a = before.anchor_at(4).expect("anchors");
        let mut after = VisualMap::new();
        after.push_mapped(0, "lead".into());
        after.push_mapped(2, "other".into());
        assert_eq!(after.resolve_anchor(a), None);
    }

    #[test]
    fn single_row_block_resolves_to_its_row() {
        let mut m = VisualMap::new();
        m.push_mapped(0, "a".into());
        m.push_mapped(1, "b".into());
        let a = m.anchor_at(1).expect("anchors");
        assert_eq!(
            a,
            BlockAnchor {
                output: 1,
                intra: 0
            }
        );
        assert_eq!(m.resolve_anchor(a), Some(1));
    }

    /// protects: an anchor captured before a mid-flow removal (the plan
    /// block's re-paste, `1..3` out) translates to the same living line's
    /// new index before resolving — the scrolled-up frame holds still.
    /// fails_when: the anchor resolves against the pre-splice numbering and
    /// lands on the wrong line (the frame jumps). no_claim: what the
    /// viewport does with the resolved head.
    // A one-move list is exactly the case under test — the lint's "you meant
    // `vec![x; n]`" heuristic does not apply.
    #[allow(clippy::single_range_in_vec_init)]
    #[test]
    fn translate_shifts_anchors_below_a_removal() {
        let moves = [1..3];
        // Lines below the removed range shift up by its length; above stay.
        assert_eq!(translate_index(&moves, 0), 0);
        assert_eq!(translate_index(&moves, 4), 2);
        // Intra offset survives — the owning line did.
        let a = BlockAnchor {
            output: 4,
            intra: 2,
        }
        .translate(&moves);
        assert_eq!(
            a,
            BlockAnchor {
                output: 2,
                intra: 2
            }
        );
    }

    /// protects: an anchor INSIDE the removed range lands on the boundary
    /// (the line that took its place) with a fresh intra offset — nearest
    /// living content, not a raw-index jump. fails_when: the anchor points
    /// at vanished rows and the view teleports. no_claim: that the boundary
    /// is what the user wants to read — the content they anchored on is
    /// gone; this is the least-surprise landing.
    #[allow(clippy::single_range_in_vec_init)] // one-move list, see above
    #[test]
    fn translate_maps_removed_content_to_the_boundary() {
        let moves = [1..3];
        assert_eq!(translate_index(&moves, 2), 1);
        let a = BlockAnchor {
            output: 2,
            intra: 5,
        }
        .translate(&moves);
        assert_eq!(
            a,
            BlockAnchor {
                output: 1,
                intra: 0
            }
        );
        // Chained removals compose chronologically.
        let chained = [1..3, 0..1];
        assert_eq!(translate_index(&chained, 4), 1);
    }
}
