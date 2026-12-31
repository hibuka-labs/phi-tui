//! Streaming tail state machine: accumulates fragmented `TextDelta`/`ThoughtDelta`
//! into a pending buffer and flushes whole lines on structural events.
//!
//! Extracted from the `App` god-object (previously `pending_text`/`pending_thought`/
//! `pending_agent`/`tail_wrap` + the `push_*`/`flush_*` methods). The state is
//! now unit-testable standalone; `App` owns one instance and commits the returned
//! [`OutputLine`]s into its transcript.

use crate::lines::{LineDetail, LineKind, OutputLine};
use crate::wrap::WrapCache;
use std::marker::PhantomData;
use std::time::Instant;

/// Live, uncommitted streaming state for one turn.
///
/// Text is delivered as one delta per token; accumulating here and splitting
/// into lines only when a structural event (or style switch) forces a flush
/// keeps ~1000 deltas/turn from producing ~1000 output rows.
///
/// `S` is the style token carried by committed lines (see [`OutputLine`]).
/// The buffer itself stores only plain text, so `S` is carried by
/// `PhantomData` (as `fn() -> S`: covariant, no bounds/drop impact) purely to
/// type the flushed lines.
#[derive(Debug)]
pub struct StreamState<S = ()> {
    pending_text: String,
    pending_thought: String,
    pending_agent: Option<String>,
    /// Start clock of the pending thought segment (its first delta) — the
    /// measurement behind `LineDetail::Folded::duration_secs`.
    thought_started: Option<Instant>,
    tail_wrap: WrapCache,
    _style: PhantomData<fn() -> S>,
}

impl<S> StreamState<S> {
    pub fn new(width: usize) -> Self {
        Self {
            pending_text: String::new(),
            pending_thought: String::new(),
            pending_agent: None,
            thought_started: None,
            tail_wrap: WrapCache::new(width),
            _style: PhantomData,
        }
    }

    /// Accumulate an AI-prose delta. Flushes any pending thought (and pending
    /// text from a different agent) first; returns the lines committed by those
    /// flushes so the caller can append them to the transcript in order.
    pub fn push_text(&mut self, text: &str, agent: Option<&str>) -> Vec<OutputLine<S>> {
        let mut out = Vec::new();
        if !self.pending_thought.is_empty() {
            out.extend(self.flush_thought());
        }
        let agent = agent.map(str::to_string);
        if !self.pending_text.is_empty() && self.pending_agent != agent {
            out.extend(self.flush_text());
        }
        if self.pending_text.is_empty() {
            self.pending_agent = agent;
        }
        self.pending_text.push_str(text);
        self.tail_wrap.extend(text);
        out
    }

    /// Replace the pending text wholesale (the stream carried content the
    /// consumer scrubbed before commit — e.g. leaked tool-call markup). The
    /// pending thought is untouched.
    pub fn replace_pending_text(&mut self, text: &str) {
        self.pending_text.clear();
        self.pending_text.push_str(text);
        self.tail_wrap.reset();
        if !text.is_empty() {
            self.tail_wrap.extend(text);
        }
    }

    /// Accumulate a reasoning delta (flushed into a Thought block on switch).
    pub fn push_thought(&mut self, text: &str, agent: Option<&str>) -> Vec<OutputLine<S>> {
        let mut out = Vec::new();
        if !self.pending_text.is_empty() {
            out.extend(self.flush_text());
        }
        let agent = agent.map(str::to_string);
        if !self.pending_thought.is_empty() && self.pending_agent != agent {
            out.extend(self.flush_thought());
        }
        if self.pending_thought.is_empty() {
            self.pending_agent = agent;
            self.thought_started = Some(Instant::now());
        }
        self.pending_thought.push_str(text);
        self.tail_wrap.extend(text);
        out
    }

    /// Commit any pending text/thought into whole lines (thought first, then
    /// prose), returning the lines to append to the transcript.
    pub fn flush(&mut self) -> Vec<OutputLine<S>> {
        let mut out = self.flush_thought();
        out.extend(self.flush_text());
        out
    }

    pub fn has_pending_text(&self) -> bool {
        !self.pending_text.is_empty()
    }

    pub fn has_pending_thought(&self) -> bool {
        !self.pending_thought.is_empty()
    }

    /// The agent accumulating the current pending buffer, if any. `None` for the
    /// root agent or when nothing is pending.
    pub fn pending_agent(&self) -> Option<&str> {
        self.pending_agent.as_deref()
    }

    /// The live streaming tail as incrementally-wrapped lines. Returns `None`
    /// when there is no uncommitted text/thought.
    pub fn tail_lines(&self) -> Option<(&[String], LineKind)> {
        if !self.pending_text.is_empty() {
            Some((self.tail_wrap.lines(), LineKind::Normal))
        } else if !self.pending_thought.is_empty() {
            Some((self.tail_wrap.lines(), LineKind::Thought))
        } else {
            None
        }
    }

    /// Raw pending text for markdown rendering (streaming tail).
    pub fn tail_raw(&self) -> Option<(&str, LineKind)> {
        if !self.pending_text.is_empty() {
            Some((&self.pending_text, LineKind::Normal))
        } else if !self.pending_thought.is_empty() {
            Some((&self.pending_thought, LineKind::Thought))
        } else {
            None
        }
    }

    /// Rebuild the tail cache at a new wrap width, keeping any pending text.
    /// Called from `App::set_wrap_width` on terminal resize.
    pub fn rewrap(&mut self, width: usize) {
        let source = if !self.pending_text.is_empty() {
            self.pending_text.clone()
        } else if !self.pending_thought.is_empty() {
            self.pending_thought.clone()
        } else {
            String::new()
        };
        self.tail_wrap = WrapCache::new(width);
        if !source.is_empty() {
            self.tail_wrap.extend(&source);
        }
    }

    /// Commit the pending thought. Long segments (more than 2 wrapped lines)
    /// collapse into ONE folded `OutputLine` carrying a `LineDetail::Folded`
    /// (full raw + precomputed counts); the renderer decides folded vs
    /// expanded. Short segments keep the legacy per-line shape — folding a
    /// one-liner into a summary row would be noise.
    fn flush_thought(&mut self) -> Vec<OutputLine<S>> {
        if self.pending_thought.is_empty() {
            return Vec::new();
        }
        let original = self.pending_thought.clone();
        self.pending_thought.clear();
        let duration_secs = self.thought_started.take().map(|t| t.elapsed().as_secs());
        let agent_prefix = self
            .pending_agent
            .take()
            .map(|p| format!("[{p}] "))
            .unwrap_or_default();
        let wrapped: Vec<String> = self.tail_wrap.lines().to_vec();
        self.tail_wrap.reset();

        // Every settled segment folds (2026-11-28): 思考只以折叠形态存在——
        // loose gray blips read as unidentified noise；adjacent segments coalesce at the commit seam
        // (design: consecutive thoughts coalesce，no visible row between means one fold, never two summaries).

        // Long segment: one folded line. `text` is the first-line preview
        // (style-blind plain text for copy/frame capture); the summary line
        // is composed by the renderer from the counts in `detail` — the data
        // layer does not own product phrasing. `original` stays None: its
        // only consumer, `Transcript::rewrap_output`, would unfold this line
        // on resize and drop `detail`; `detail.raw` is the single source.
        let char_count = original.chars().count();
        let mut first = wrapped[0].clone();
        if !agent_prefix.is_empty() {
            first = format!("{agent_prefix}{first}");
        }
        // `raw` carries the same `[{agent}] ` attribution as `text`: expansion
        // wraps `raw`, so the author stays visible there, and the live
        // loose-mode stream (same prefix on its first row) does not drop it at
        // the commit seam. `char_count` counts the thought itself (prefix
        // chrome excluded) so the tok estimate stays about content.
        let raw = if agent_prefix.is_empty() {
            original
        } else {
            format!("{agent_prefix}{original}")
        };
        vec![OutputLine {
            spans: None,
            original: None,
            detail: Some(LineDetail::Folded {
                raw,
                line_count: wrapped.len(),
                char_count,
                duration_secs,
                // The thought's summary row is a count, not the thought's
                // first line — the body owns the whole payload.
                meta_head: crate::lines::MetaHead::None,
            }),
            text: first,
            kind: LineKind::Thought,
            tool_state: None,
            process: false,
        }]
    }

    fn flush_text(&mut self) -> Vec<OutputLine<S>> {
        if self.pending_text.is_empty() {
            return Vec::new();
        }
        let original = self.pending_text.clone();
        self.pending_text.clear();
        let prefix = self
            .pending_agent
            .take()
            .map(|p| format!("[{p}] "))
            .unwrap_or_default();
        // Store the full raw text in ONE OutputLine. The renderer will parse
        // it through markdown and wrap at display time, so markdown syntax
        // that spans multiple visual lines (headings, bold, tables) is preserved.
        let text = if prefix.is_empty() {
            original.clone()
        } else {
            format!("{prefix}{original}")
        };
        self.tail_wrap.reset();
        vec![OutputLine {
            spans: None,
            original: Some(original),
            detail: None,
            text,
            kind: LineKind::Normal,
            tool_state: None,
            process: false,
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_wraps_long_text_at_new_width() {
        let mut st: StreamState = StreamState::new(100);
        let long = "a".repeat(250);
        st.push_text(&long, None);
        let (lines, kind) = st.tail_lines().expect("tail present");
        assert_eq!(
            lines,
            ["a".repeat(100), "a".repeat(100), "a".repeat(50)].as_slice()
        );
        assert_eq!(kind, LineKind::Normal);
    }

    #[test]
    fn push_accumulates_and_flush_commits() {
        let mut st: StreamState = StreamState::new(100);
        assert!(st.tail_lines().is_none());
        let l = st.push_text("hel", None);
        assert!(l.is_empty(), "no flush on same-agent accumulation");
        let l = st.push_text("lo", None);
        assert!(l.is_empty());
        let (lines, _) = st.tail_raw().expect("tail present");
        assert_eq!(lines, "hello");
        // A structural flush commits the raw text as one Normal line.
        let flushed = st.flush();
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].text, "hello");
        assert_eq!(flushed[0].kind, LineKind::Normal);
        assert!(st.tail_lines().is_none());
    }

    #[test]
    fn thought_flips_to_text_with_flush() {
        let mut st: StreamState = StreamState::new(100);
        st.push_thought("hmm", None);
        let (lines, kind) = st.tail_lines().expect("thought tail present");
        assert_eq!(lines, ["hmm".to_string()].as_slice());
        assert_eq!(kind, LineKind::Thought);
        // Switching to prose flushes the thought into committed lines.
        let flushed = st.push_text("answer", None);
        assert_eq!(flushed.len(), 1, "thought flush returns one Thought line");
        assert_eq!(flushed[0].kind, LineKind::Thought);
        let (_, kind) = st.tail_raw().expect("text tail present");
        assert_eq!(kind, LineKind::Normal);
    }

    #[test]
    fn agent_change_flushes_pending_text() {
        let mut st: StreamState = StreamState::new(100);
        st.push_text("root text", None);
        let flushed = st.push_text("child text", Some("root/searcher"));
        // Root prose committed as a prefixed Normal line.
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].kind, LineKind::Normal);
        assert_eq!(flushed[0].text, "root text");
    }

    #[test]
    fn long_thought_flushes_to_one_folded_line() {
        let mut st: StreamState = StreamState::new(20);
        let body = "think ".repeat(30); // 180 chars, wraps at width 20
        st.push_thought(&body, None);
        let flushed = st.flush();
        assert_eq!(flushed.len(), 1, "long thought folds to ONE line");
        let l = &flushed[0];
        assert_eq!(l.kind, LineKind::Thought);
        assert_eq!(
            l.original, None,
            "folded line must NOT carry original: rewrap_output would \
             unfold it on resize and drop detail; detail.raw is the source"
        );
        // text = style-blind first-line preview (no agent prefix here).
        let expected_first = crate::wrap::wrap(&body, 20)[0].clone();
        assert_eq!(l.text, expected_first);
        match &l.detail {
            Some(LineDetail::Folded {
                raw,
                line_count,
                char_count,
                duration_secs,
                meta_head: _,
            }) => {
                assert_eq!(raw, &body);
                assert_eq!(*char_count, body.chars().count());
                assert_eq!(*line_count, crate::wrap::wrap(&body, 20).len());
                // A committed thought segment always carries its duration —
                // the measurement is taken from the first delta to the flush.
                assert!(duration_secs.is_some());
            }
            other => panic!("expected folded Thought detail, got {other:?}"),
        }
        assert!(st.tail_lines().is_none(), "pending consumed");
    }

    #[test]
    fn folded_line_carries_agent_prefix_in_text() {
        let mut st: StreamState = StreamState::new(20);
        st.push_thought(&"abc ".repeat(40), Some("root/searcher"));
        let flushed = st.flush();
        assert_eq!(flushed.len(), 1);
        assert!(flushed[0].text.starts_with("[root/searcher] "));
        match &flushed[0].detail {
            Some(LineDetail::Folded { raw, .. }) => assert!(
                raw.starts_with("[root/searcher] "),
                "detail.raw keeps the author: expansion wraps raw, and the                  loose-mode stream must not drop the prefix at the seam"
            ),
            other => panic!("expected folded Thought detail, got {other:?}"),
        }
    }

    /// protects: 短段也折 (**2026-11-28 reversal** of the legacy loose rows —
    /// user decision: 思考只以折叠形态存在). A one-line blip folds into one
    /// summary row; loose gray lines read as unidentified noise.
    /// fails_when: a short segment leaks loose thought rows.
    #[test]
    fn short_segments_fold_too() {
        let mut st: StreamState = StreamState::new(100);
        st.push_thought("hmm ok", None);
        let flushed = st.flush();
        assert_eq!(flushed.len(), 1, "one fold row, not loose lines");
        assert!(matches!(flushed[0].detail, Some(LineDetail::Folded { .. })));
        assert_eq!(flushed[0].kind, LineKind::Thought);
    }

    #[test]
    fn thought_to_text_interleave_folds_each_segment() {
        let mut st: StreamState = StreamState::new(10);
        st.push_thought(&"abcdef ".repeat(20), None);
        let flushed = st.push_text("answer", None); // implicit thought flush
        assert_eq!(flushed.len(), 1);
        assert!(matches!(flushed[0].detail, Some(LineDetail::Folded { .. })));
        let flushed = st.flush(); // the prose segment
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].kind, LineKind::Normal);
    }

    /// protects: the old 2-line boundary is gone with the reversal above —
    /// every segment folds, including the exact-two-liners.
    /// fails_when: the boundary leaks two loose rows again.
    #[test]
    fn exactly_two_wrapped_lines_fold() {
        let mut st: StreamState = StreamState::new(20);
        let body = "x".repeat(40); // wraps to exactly 2 lines
        st.push_thought(&body, None);
        let flushed = st.flush();
        assert_eq!(flushed.len(), 1, "boundary: folds like any segment");
        assert!(matches!(flushed[0].detail, Some(LineDetail::Folded { .. })));
    }

    #[test]
    fn exactly_three_wrapped_lines_fold() {
        let mut st: StreamState = StreamState::new(20);
        st.push_thought(&"x".repeat(41), None); // wraps to exactly 3 lines
        let flushed = st.flush();
        assert_eq!(flushed.len(), 1, "boundary: 3 lines = folded");
        assert!(matches!(flushed[0].detail, Some(LineDetail::Folded { .. })));
    }

    #[test]
    fn replace_pending_text_rewrites_before_commit() {
        let mut st: StreamState<()> = StreamState::new(40);
        st.push_text("good prose", None);
        st.replace_pending_text("cleaned");
        let lines = st.flush();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "cleaned");
    }
}
