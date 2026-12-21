//! Text-wrapping helpers for the TUI: hard-wrap at display columns (CJK-aware)
//! and an incremental accumulator for the streaming tail.
//!
//! Extracted from `app.rs` so the streaming state machine and the renderer can
//! both use them without reaching into the `App` god-object.

use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

/// Normalize line endings to `\n`.
///
/// `\r\n` and lone `\r` are line breaks everywhere else (macOS clipboard
/// paragraphs — TextEdit/PDF copy hand out CR), but every row splitter here
/// cuts on `\n` only, so an un-normalized paste lands glued into one block:
/// the paragraphs' row structure is invisible — control chars are dropped at
/// paint (ratatui `set_stringn`) — so the paste reads as "not rendered"
/// (incident 20261221_4a22cd52). Call at text-intake boundaries (composer
/// insert, user echo); [`wrap_rows`] stays generic so tool output keeps its
/// `\r` semantics.
pub fn normalize_newlines(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('\r') {
        return std::borrow::Cow::Borrowed(s);
    }
    std::borrow::Cow::Owned(s.replace("\r\n", "\n").replace('\r', "\n"))
}

/// Hard-wrap text to `width` display columns: split on existing newlines, then
/// break over-long runs at cluster boundaries. Each cluster's width is its
/// terminal column count (ASCII = 1, wide CJK = 2, a keycap = 2, trailing
/// combining marks ride their base), so a line of Chinese wraps at the same
/// visual width as a line of English.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    wrap_rows(text, width).into_iter().map(|(s, _)| s).collect()
}

/// Like [`wrap`], but every row also carries its copy [`Seam`](crate::visual::Seam)
/// — how it joins to the previous row. A break that split one logical line
/// (over-long run) is [`Seam::Glue`](crate::visual::Seam::Glue); a row that
/// follows a real newline is [`Seam::Break`](crate::visual::Seam::Break). The
/// breaking whitespace is kept as the next row's leading
/// space (never dropped), so a glued seam reproduces the text exactly.
pub fn wrap_rows(text: &str, width: usize) -> Vec<(String, crate::visual::Seam)> {
    use crate::visual::Seam;
    let width = width.max(1);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            out.push((String::new(), Seam::Break));
            continue;
        }
        let mut line = String::new();
        let mut col = 0usize;
        let mut seam = Seam::Break;
        for cluster in width_clusters(raw) {
            let cw = display_width(cluster);
            // Break before a cluster that would overflow the line, unless the
            // line is still empty (a single over-wide cluster still gets its
            // own line).
            if col + cw > width && !line.is_empty() {
                out.push((std::mem::take(&mut line), seam));
                col = 0;
                seam = Seam::Glue;
            }
            line.push_str(cluster);
            col += cw;
        }
        out.push((line, seam));
    }
    out
}

/// Collapse whitespace and truncate to a single line of at most `max` chars.
/// ASCII `...` (not `…`): CJK fonts render `…` double-width while callers
/// budget single-width cells — the drift pushes rows off-screen.
pub fn one_line(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut out: String = flat.chars().take(max.saturating_sub(3)).collect();
        // A char-count cut can split an emoji cluster in half; drop the
        // orphan marks so the preview never carries a partial cluster (the
        // terminal draws those as keycap boxes — see `take_width_prefix`).
        while out
            .chars()
            .next_back()
            .is_some_and(|c| c.width().unwrap_or(0) == 0)
        {
            out.pop();
        }
        out + "..."
    }
}

/// Which end of a string an elision keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elide {
    /// Keep the front: `description prefix...`.
    Head,
    /// Keep the back: `.../bg_wake_tests.rs`. With `sep`, whole `sep`-separated
    /// components are kept (right to left) so the tail stops on a boundary.
    Tail { sep: Option<char> },
}

/// Truncate `s` to at most `max_cols` display columns, marking the cut with
/// ASCII `...` (CJK fonts render `…` double-width — see [`one_line`]).
///
/// Width-aware (CJK = 2 columns, combining marks = 0) and char-boundary safe:
/// the returned string never splits a char and never exceeds `max_cols`. A
/// zero budget yields an empty string — the only thing that fits.
pub fn elide(s: &str, max_cols: usize, mode: Elide) -> String {
    const DOTS: &str = "...";
    const DOTS_W: usize = 3;
    if max_cols == 0 {
        return String::new();
    }
    if display_width(s) <= max_cols {
        return s.to_string();
    }
    if max_cols <= DOTS_W {
        return ".".repeat(max_cols);
    }
    let budget = max_cols - DOTS_W;
    match mode {
        Elide::Head => format!("{}{DOTS}", take_width_prefix(s, budget)),
        Elide::Tail { sep } => format!("{DOTS}{}", take_tail(s, budget, sep)),
    }
}

/// Middle truncation: keep a head and a tail, cut the middle (codex borrow,
/// 2026-11-28). A command's tail (`| wc -l`, `2>&1`) carries meaning that a
/// pure [`Elide::Head`] cut drops, so the row keeps both ends. ASCII `...`
/// marks the cut. Width-aware like [`elide`]; when `s` fits `head_cols +
/// tail_cols + 3` it comes back whole — no marker, no split.
pub fn elide_head_tail(s: &str, head_cols: usize, tail_cols: usize) -> String {
    const DOTS: &str = "...";
    const DOTS_W: usize = 3;
    if display_width(s) <= head_cols + tail_cols + DOTS_W {
        return s.to_string();
    }
    format!(
        "{}{DOTS}{}",
        take_width_prefix(s, head_cols),
        take_tail(s, tail_cols, None)
    )
}

/// Right-pad `s` with spaces out to `cols` display columns — the padding
/// counterpart to [`elide`], for laying fixed-width table columns out.
///
/// Pads by terminal columns, not chars: `format!("{:<w$}", s)` counts chars,
/// so a CJK cell (2 columns per char) overshoots and shoves the next column
/// out of alignment. Never truncates — pass [`elide`] first if the text must
/// also fit; text already wider than `cols` comes back unchanged.
pub fn pad_cols(s: &str, cols: usize) -> String {
    let used = display_width(s);
    if used >= cols {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(cols - used))
    }
}

/// Terminal columns used by `s` — the **budget** width.
///
/// Per char via [`crate::width::char_width`]: East Asian *Ambiguous* glyphs
/// (`—`, `…`, `━`, `⠋`, …) budget 2 because a CJK font draws them 2 and a row
/// packed to the strict count wraps mid-run there, shifting the grid
/// (20261210_52e9fd86). One policy everywhere: a row that fits here fits on
/// any terminal.
fn display_width(s: &str) -> usize {
    crate::width::str_width(s)
}

/// Split `s` into width clusters: a visible char with the zero-width marks
/// that follow it. A leading run of orphan marks is its own (zero-width)
/// cluster — its base is elsewhere, so it must not ride along with the next
/// visible char.
fn width_clusters(s: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0usize;
    for (i, c) in s.char_indices() {
        if c.width().unwrap_or(0) > 0 {
            if i > start {
                out.push(&s[start..i]);
            }
            start = i;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Longest cluster-boundary prefix of `s` that fits in `budget` columns.
///
/// Cluster-safe: a cut lands between width clusters, so a prefix can never
/// end with a partial emoji cluster (`"1\u{FE0F}"` of a
/// `1\u{FE0F}\u{20E3}` keycap). The orphan half prints as a keycap box on
/// the terminal, and its cell width disagrees with the drawn glyph, leaving
/// stale cells the diff never clears.
fn take_width_prefix(s: &str, budget: usize) -> &str {
    let mut used = 0usize;
    let mut end = 0usize;
    for cluster in width_clusters(s) {
        let cw = display_width(cluster);
        if used + cw > budget {
            break;
        }
        used += cw;
        end += cluster.len();
    }
    &s[..end]
}

/// Tail of `s` for the elision, at most `budget` columns. With `sep`, whole
/// components are taken right-to-left (joined by `sep`, leading `sep`
/// included); at least one non-empty component must fit — a trailing `sep`
/// yields an empty final component that would otherwise satisfy the fit check
/// on its own and collapse the row to a bare `sep`. When no component fits,
/// falls back to a plain char-level tail that fills the budget.
///
/// Cluster-safe: a cut between a base char and its zero-width marks would
/// open the tail with the orphan half of an emoji cluster (the keycap-box
/// artifact), so orphan marks at the tail start are dropped — their base is
/// on the head side and keeps its own rendering.
fn take_tail(s: &str, budget: usize, sep: Option<char>) -> String {
    if let Some(sep) = sep
        && budget >= 2
    {
        // One column is reserved for the leading `sep` after the dots.
        let comp_budget = budget - 1;
        let mut parts: Vec<&str> = Vec::new();
        let mut used = 0usize;
        for comp in s.split(sep).rev() {
            let extra = display_width(comp)
                + if parts.is_empty() {
                    0
                } else {
                    sep.width().unwrap_or(0)
                };
            if used + extra > comp_budget {
                break;
            }
            used += extra;
            parts.push(comp);
        }
        if parts.iter().any(|p| !p.is_empty()) {
            parts.reverse();
            let mut out = String::from(sep);
            out.push_str(&parts.join(&sep.to_string()));
            return strip_leading_marks(&out).to_string();
        }
    }
    // Degrade: fill the budget with the plain tail.
    let clusters = width_clusters(s);
    let mut used = 0usize;
    let mut start = s.len();
    for cluster in clusters.into_iter().rev() {
        let cw = display_width(cluster);
        if used + cw > budget {
            break;
        }
        used += cw;
        start -= cluster.len();
    }
    strip_leading_marks(&s[start..]).to_string()
}

/// Drop zero-width orphan marks at the front of `s` (see [`take_tail`]).
fn strip_leading_marks(s: &str) -> &str {
    let mut start = 0usize;
    for (i, c) in s.char_indices() {
        if c.width().unwrap_or(0) != 0 {
            break;
        }
        start = i + c.len_utf8();
    }
    &s[start..]
}

/// Wrap one styled line to `width` display columns, keeping every span's
/// style and breaking at whitespace where there is any.
///
/// Markdown output is one `Line` per paragraph, made of several styled spans
/// (bold runs, code spans, links). The transcript's `Paragraph` widget does
/// not soft-wrap — a single over-wide line is clipped at the terminal edge,
/// so the tail of a long answer silently disappears from the screen while
/// still sitting in the transcript. Wrapping at the span level is the only
/// way to fix that without flattening the styling back to plain text.
///
/// Whitespace is the preferred break point (prose reads correctly); a run
/// with no whitespace in `width` columns (a long path, a URL) is broken at a
/// char boundary so it can never overflow. Widths are terminal columns, so a
/// Chinese paragraph wraps at the same visual width as an English one.
///
/// The line's own `style` and `alignment` are carried onto every row.
pub fn wrap_line(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    wrap_line_rows(line, width)
        .into_iter()
        .map(|(l, _)| l)
        .collect()
}

/// Like [`wrap_line`], but every row also carries its copy
/// [`Seam`](crate::visual::Seam). The breaking whitespace is *consumed* by the
/// wrap (it is dropped from both rows, keeping the rows gap-free on screen),
/// so a break at whitespace re-joins with
/// [`Seam::Space`](crate::visual::Seam::Space) and a hard break
/// inside a run with [`Seam::Glue`](crate::visual::Seam::Glue).
pub fn wrap_line_rows(
    line: Line<'static>,
    width: usize,
) -> Vec<(Line<'static>, crate::visual::Seam)> {
    use crate::visual::Seam;
    let width = width.max(1);
    if display_width_line(&line) <= width {
        return vec![(line, Seam::Break)];
    }
    let Line {
        style,
        alignment,
        spans,
    } = line;

    let mut out: Vec<(Vec<Span<'static>>, Seam)> = Vec::new();
    let mut row: Vec<Span<'static>> = Vec::new();
    let mut col = 0usize;
    // The seam of the row being built (how it joins to the previous one), and
    // whether the current row's tail is a whitespace run (`Some` = yes, and
    // whether that run held a real newline).
    let mut seam = Seam::Break;
    let mut tail_space: Option<bool> = None;

    // Flatten to alternating whitespace / non-whitespace runs, each keeping
    // the spans it was cut out of. Doing this up front keeps the fill loop
    // simple: it never has to think about span boundaries.
    for run in split_runs(spans) {
        let is_space = run_is_space(&run);
        let run_newline = run
            .iter()
            .any(|s| s.content.contains('\n') || s.content.contains('\r'));
        let w = display_width_spans(&run);
        if is_space {
            if row.is_empty() {
                // At the line head the spaces are indentation (markdown list
                // nesting) and must survive; at any later empty row they are
                // the space that caused the break and must not lead the row.
                if !out.is_empty() {
                    continue;
                }
                if w > width {
                    continue; // deeper than a whole row can show
                }
                col += w;
                row.extend(run);
                tail_space = Some(run_newline);
                continue;
            }
            if col + w > width {
                out.push((std::mem::take(&mut row), seam));
                col = 0;
                seam = if run_newline {
                    Seam::Break
                } else {
                    Seam::Space
                };
                tail_space = None;
                continue;
            }
            col += w;
            row.extend(run);
            tail_space = Some(run_newline);
            continue;
        }
        if col + w <= width {
            col += w;
            row.extend(run);
            tail_space = None;
            continue;
        }
        // Doesn't fit on this row. Put it on a fresh one — and if it is still
        // too wide for a whole row, hard-break it at char boundaries.
        if !row.is_empty() {
            out.push((std::mem::take(&mut row), seam));
            col = 0;
            seam = match tail_space {
                None => Seam::Glue,
                Some(false) => Seam::Space,
                Some(true) => Seam::Break,
            };
            tail_space = None;
        }
        for piece in hard_break_spans(run, width) {
            let pw = display_width_spans(&piece);
            if col + pw > width && !row.is_empty() {
                out.push((std::mem::take(&mut row), seam));
                col = 0;
                seam = Seam::Glue;
            }
            col += pw;
            row.extend(piece);
            tail_space = None;
        }
    }
    out.push((row, seam));

    out.into_iter()
        .map(|(mut row, seam)| {
            // A space that fit at the row end stays in `row` even though the
            // next run broke to a new row; drop it so every row's plain text
            // (selection/copy) has no phantom trailing gap.
            trim_trailing_space(&mut row);
            (
                Line {
                    style,
                    alignment,
                    spans: row,
                },
                seam,
            )
        })
        .collect()
}

/// Drop trailing whitespace-only spans, unless the row is nothing but spaces
/// (an indentation-only row — emptying it would lose a visual line).
fn trim_trailing_space(spans: &mut Vec<Span<'static>>) {
    let has_content = spans
        .iter()
        .any(|s| !s.content.chars().all(char::is_whitespace));
    if !has_content {
        return;
    }
    while spans
        .last()
        .is_some_and(|s| s.content.chars().all(char::is_whitespace))
    {
        spans.pop();
    }
}

/// Display columns used by a styled line (sum over its spans).
fn display_width_line(line: &Line<'_>) -> usize {
    display_width_spans(&line.spans)
}

/// Display columns used by a run of spans.
fn display_width_spans(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|s| display_width(s.content.as_ref()))
        .sum()
}

/// True when every char in the run is whitespace (or the run is empty).
fn run_is_space(spans: &[Span<'_>]) -> bool {
    spans
        .iter()
        .all(|s| s.content.chars().all(char::is_whitespace))
}

/// Split a line's spans into alternating whitespace / non-whitespace runs.
///
/// A span that straddles the boundary is split in two, so every run is
/// uniform and the fill loop can treat it as one unit.
fn split_runs(spans: Vec<Span<'static>>) -> Vec<Vec<Span<'static>>> {
    let mut runs: Vec<Vec<Span<'static>>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut current_space: Option<bool> = None;

    for span in spans {
        let mut buf = String::new();
        let mut buf_space: Option<bool> = None;
        for c in span.content.chars() {
            let is_space = c.is_whitespace();
            if buf_space.is_some_and(|p| p != is_space) {
                current.push(Span::styled(std::mem::take(&mut buf), span.style));
            }
            if current_space.is_some_and(|p| p != is_space) && !current.is_empty() {
                runs.push(std::mem::take(&mut current));
            }
            current_space = Some(is_space);
            buf_space = Some(is_space);
            buf.push(c);
        }
        if !buf.is_empty() {
            current.push(Span::styled(buf, span.style));
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs
}

/// Hard-break a run that is wider than one row, at cluster boundaries, into
/// pieces of at most `width` columns. Styles ride along with their chars.
fn hard_break_spans(spans: Vec<Span<'static>>, width: usize) -> Vec<Vec<Span<'static>>> {
    let mut pieces: Vec<Vec<Span<'static>>> = Vec::new();
    let mut piece: Vec<Span<'static>> = Vec::new();
    let mut col = 0usize;

    for span in spans {
        let mut buf = String::new();
        for cluster in width_clusters(&span.content) {
            let cw = display_width(cluster);
            // Break before a cluster that would overflow, unless the piece is
            // still empty (a single over-wide cluster gets its own row) — the
            // same rule `wrap` applies to plain strings.
            if col + cw > width && col > 0 {
                piece.push(Span::styled(std::mem::take(&mut buf), span.style));
                pieces.push(std::mem::take(&mut piece));
                col = 0;
            }
            buf.push_str(cluster);
            col += cw;
        }
        if !buf.is_empty() {
            piece.push(Span::styled(buf, span.style));
        }
    }
    if !piece.is_empty() {
        pieces.push(piece);
    }
    if pieces.is_empty() {
        pieces.push(Vec::new());
    }
    pieces
}

/// Incremental hard-wrap accumulator for the streaming tail.
///
/// The output pane renders the live (uncommitted) streaming text every frame.
/// Re-wrapping the whole tail each frame is O(total) per frame — a perf cliff on
/// long answers (30KB+ of streamed text in debug builds) that manifests as a
/// frozen scroll. This accumulates the wrapped form as deltas arrive, so
/// rendering is O(new bytes) per frame instead of O(total). Its output is
/// byte-for-byte identical to [`wrap`].
#[derive(Debug)]
pub struct WrapCache {
    width: usize,
    /// Wrapped lines; the last element is always the current (partial) line.
    lines: Vec<String>,
    /// Display columns currently used by the last line.
    col: usize,
    /// The tail cluster: placed so `lines()` shows it, but rolled back at the
    /// next `extend` — a later delta may still extend it with combining marks
    /// (a model stream can split `1\u{FE0F}\u{20E3}` across deltas), and the
    /// join changes its width (`1` + VS16 is 2 cells, not 1).
    open: String,
    /// Where the open cluster landed: (line count before, col before, whether
    /// it wrapped onto a fresh line).
    open_at: Option<(usize, usize, bool)>,
}

impl WrapCache {
    pub fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            lines: vec![String::new()],
            col: 0,
            open: String::new(),
            open_at: None,
        }
    }

    pub fn reset(&mut self) {
        self.lines.clear();
        self.lines.push(String::new());
        self.col = 0;
        self.open.clear();
        self.open_at = None;
    }

    pub fn extend(&mut self, text: &str) {
        // Re-open the tail cluster: the new bytes may extend it.
        let mut stream = std::mem::take(&mut self.open);
        if let Some((line_count, col_before, wrapped)) = self.open_at.take() {
            if wrapped {
                self.lines.truncate(line_count);
            } else {
                let line = self.lines.last_mut().expect("non-empty");
                line.truncate(line.len() - stream.len());
            }
            self.col = col_before;
        }
        stream.push_str(text);

        // A newline splits lines and closes any cluster — clusters never span
        // it (same contract as `wrap`).
        let mut units: Vec<&str> = Vec::new();
        for (i, segment) in stream.split('\n').enumerate() {
            if i > 0 {
                units.push("\n");
            }
            units.extend(width_clusters(segment));
        }
        let last = units.len().saturating_sub(1);
        for (i, unit) in units.iter().enumerate() {
            self.place(unit, i == last && *unit != "\n");
        }
    }

    /// Place one cluster (or a `"\n"` line break). With `open`, the cluster is
    /// recorded for rollback — see [`WrapCache::extend`].
    fn place(&mut self, unit: &str, open: bool) {
        let col_before = self.col;
        let line_count = self.lines.len();
        if unit == "\n" {
            self.lines.push(String::new());
            self.col = 0;
            return;
        }
        let cw = display_width(unit);
        // Break before a cluster that would overflow the line, unless the line
        // is still empty (a single over-wide cluster still gets its own line) —
        // mirrors `wrap`.
        let last_empty = self.lines.last().is_none_or(|l| l.is_empty());
        let mut wrapped = false;
        if self.col + cw > self.width && !last_empty {
            self.lines.push(String::new());
            self.col = 0;
            wrapped = true;
        }
        self.lines.last_mut().expect("non-empty").push_str(unit);
        self.col += cw;
        if open {
            self.open = unit.to_string();
            self.open_at = Some((line_count, col_before, wrapped));
        }
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Alignment;
    use ratatui::style::{Color, Modifier, Style};

    /// True when `s` carries a torn keycap: a `U+20E3` outside a whole
    /// `<base>\u{FE0F}\u{20E3}` cluster. A loose `U+20E3` prints as a
    /// keycap box on the terminal (2026-11-30 artifact).
    fn has_orphan_marks(s: &str) -> bool {
        let chars: Vec<char> = s.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            if c != '\u{20E3}' {
                continue;
            }
            let whole = i >= 2 && chars[i - 1] == '\u{FE0F}' && chars[i - 2] != '\u{20E3}';
            if !whole {
                return true;
            }
        }
        false
    }

    /// A keycap cluster must survive every elision cut intact — either the
    /// whole `1\u{FE0F}\u{20E3}` lands on one side, or no half of it leaks
    /// out as an orphan mark (the source of the stray keycap boxes).
    #[test]
    fn elide_cuts_never_split_keycap_clusters() {
        let s = "execute 1\u{FE0F}\u{20E3} docs end";
        for budget in 0..=display_width(s) + 2 {
            let head = elide(s, budget, Elide::Head);
            let tail = elide(s, budget, Elide::Tail { sep: None });
            let sep_tail = elide(s, budget, Elide::Tail { sep: Some(' ') });
            let mid = elide_head_tail(s, budget, budget);
            for out in [&head, &tail, &sep_tail, &mid] {
                assert!(
                    !has_orphan_marks(out),
                    "budget {budget} split the keycap: {out:?}"
                );
            }
        }
    }

    /// Regression probe against the probe itself: a whole keycap is not a
    /// false positive, a torn one is caught.
    #[test]
    fn orphan_mark_detector_has_teeth() {
        assert!(!has_orphan_marks("1\u{FE0F}\u{20E3} ok"));
        assert!(has_orphan_marks("\u{FE0F}\u{20E3} ok"));
        assert!(has_orphan_marks("\u{20E3} ok"));
        assert!(has_orphan_marks("1\u{FE0F}\u{20E3}\u{20E3} ok"));
    }

    /// `one_line` cuts by chars; a cut inside a cluster used to leave the
    /// orphan marks glued to the preview end.
    #[test]
    fn one_line_never_leaves_partial_clusters() {
        let s = "ab 1\u{FE0F}\u{20E3} cdefghij";
        for max in 0..=s.len() + 2 {
            let out = one_line(s, max);
            assert!(!has_orphan_marks(&out), "max {max} tore a cluster: {out:?}");
        }
    }

    #[test]
    fn wrap_preserves_blank_lines_and_hard_wraps() {
        let lines = wrap("abc\ndefghij", 3);
        assert_eq!(lines, vec!["abc", "def", "ghi", "j"]);
        let empty = wrap("", 3);
        assert_eq!(empty, vec![""]);
    }

    #[test]
    fn wrap_multi_line() {
        let lines = wrap("one\ntwo", 100);
        assert_eq!(lines, vec!["one", "two"]);
    }

    #[test]
    fn wrap_counts_wide_cjk_as_two_columns() {
        // Four wide glyphs are 8 columns; at width 4 they split in half.
        assert_eq!(wrap("你好世界", 4), vec!["你好", "世界"]);
        // A wide glyph straddling the boundary is pushed to the next line.
        assert_eq!(wrap("a你b", 3), vec!["a你", "b"]);
        // ASCII is unchanged: width-1 glyphs wrap exactly as before.
        assert_eq!(wrap("abcdefgh", 3), vec!["abc", "def", "gh"]);
    }

    #[test]
    fn elide_head_tail_keeps_both_ends() {
        // Both ends survive the cut (the tail carries meaning), the middle
        // is what goes, and a fit comes back whole.
        let s = "cd /repo && find . -name '*.rs' | sort | wc -l";
        let cut = elide_head_tail(s, 10, 7);
        assert!(cut.starts_with("cd /repo &"), "head kept: {cut}");
        assert!(cut.ends_with("| wc -l"), "tail kept: {cut}");
        assert!(cut.contains("..."), "cut marked: {cut}");
        assert_eq!(elide_head_tail(s, 100, 100), s, "a fit comes back whole");
    }

    #[test]
    fn wrap_cache_matches_wrap_whole_and_incremental() {
        let cases = [
            "abc\ndefghij",
            "one\ntwo",
            "你好世界",
            "a你b",
            "abcdefgh",
            "a\n\nb",
            "trailing newline\n",
            "",
            "exactlywidth",
        ];
        for &s in &cases {
            for width in [1usize, 2, 3, 4, 100] {
                let expected = wrap(s, width);
                // Whole-string extend.
                let mut whole = WrapCache::new(width);
                whole.extend(s);
                assert_eq!(
                    whole.lines(),
                    expected.as_slice(),
                    "whole-extend {s:?} @{width}"
                );
                // Char-by-char extend (true incrementality).
                let mut incr = WrapCache::new(width);
                for c in s.chars() {
                    let mut buf = [0u8; 4];
                    incr.extend(c.encode_utf8(&mut buf));
                }
                assert_eq!(
                    incr.lines(),
                    expected.as_slice(),
                    "char-extend {s:?} @{width}"
                );
            }
        }
    }

    fn row_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn wrap_line_is_identity_for_a_line_that_fits() {
        let line = Line::from(vec![Span::raw("hello "), Span::raw("world")]);
        let rows = wrap_line(line, 11);
        assert_eq!(rows.len(), 1);
        assert_eq!(row_text(&rows[0]), "hello world");
    }

    #[test]
    fn wrap_line_breaks_at_spaces_keeping_span_styles() {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let plain = Style::default();
        let line = Line::from(vec![
            Span::styled("hello ", bold),
            Span::styled("world foo", plain),
        ]);
        let rows = wrap_line(line, 11);
        // "hello world" fills the row exactly; "foo" moves down, the break
        // space is consumed (never leads or trails a row).
        let texts: Vec<String> = rows.iter().map(row_text).collect();
        assert_eq!(texts, ["hello world", "foo"]);
        // Styles ride with their chars across the break — including the join
        // space, which keeps the style of the span it was cut out of.
        assert_eq!(rows[0].spans[0].content.as_ref(), "hello");
        assert_eq!(rows[0].spans[0].style, bold);
        assert_eq!(rows[0].spans[1].content.as_ref(), " ");
        assert_eq!(rows[0].spans[1].style, bold);
        assert_eq!(rows[0].spans[2].content.as_ref(), "world");
        assert_eq!(rows[0].spans[2].style, plain);
        assert_eq!(rows[1].spans[0].content.as_ref(), "foo");
        assert_eq!(rows[1].spans[0].style, plain);
    }

    #[test]
    fn wrap_line_hard_breaks_a_word_longer_than_the_row() {
        let rows = wrap_line(Line::from(Span::raw("abcdefghij")), 4);
        let texts: Vec<String> = rows.iter().map(row_text).collect();
        assert_eq!(texts, ["abcd", "efgh", "ij"]);
    }

    #[test]
    fn wrap_line_counts_wide_cjk_as_two_columns() {
        // Four wide glyphs are 8 columns; at width 4 they split in half.
        let rows = wrap_line(Line::from(Span::raw("你好世界")), 4);
        assert_eq!(
            rows.iter().map(row_text).collect::<Vec<_>>(),
            ["你好", "世界"]
        );
        // A wide glyph straddling the boundary is pushed to the next row.
        let rows = wrap_line(Line::from(Span::raw("a你b")), 3);
        assert_eq!(rows.iter().map(row_text).collect::<Vec<_>>(), ["a你", "b"]);
    }

    #[test]
    fn wrap_line_drops_the_break_space_and_keeps_indentation() {
        // "aa bb" @4: the space that breaks the row is consumed, not kept.
        let rows = wrap_line(Line::from(Span::raw("aa bb")), 4);
        assert_eq!(rows.iter().map(row_text).collect::<Vec<_>>(), ["aa", "bb"]);
        // Leading spaces are content (list nesting), not break debris.
        let rows = wrap_line(Line::from(Span::raw("  abc")), 10);
        assert_eq!(rows.iter().map(row_text).collect::<Vec<_>>(), ["  abc"]);
    }

    #[test]
    fn wrap_line_keeps_line_style_and_alignment_on_every_row() {
        let line = Line {
            style: Style::default().fg(Color::Red),
            alignment: Some(Alignment::Center),
            spans: vec![Span::raw("aa bb cc")],
        };
        let rows = wrap_line(line, 5);
        let texts: Vec<String> = rows.iter().map(row_text).collect();
        assert_eq!(texts, ["aa bb", "cc"]);
        for row in &rows {
            assert_eq!(row.style.fg, Some(Color::Red));
            assert_eq!(row.alignment, Some(Alignment::Center));
        }
    }

    #[test]
    fn elide_keeps_short_strings_intact() {
        assert_eq!(elide("src/main.rs", 20, Elide::Head), "src/main.rs");
        assert_eq!(
            elide("src/main.rs", 20, Elide::Tail { sep: Some('/') }),
            "src/main.rs"
        );
        // Exactly at budget: untouched.
        assert_eq!(elide("abcde", 5, Elide::Head), "abcde");
    }

    #[test]
    fn elide_head_keeps_front() {
        assert_eq!(elide("abcdefghij", 8, Elide::Head), "abcde...");
    }

    #[test]
    fn elide_counts_wide_cjk_as_two_columns() {
        // Four wide glyphs = 8 columns; budget 7 = "..." (3) + 2 glyphs (4).
        assert_eq!(elide("你好世界", 7, Elide::Head), "你好...");
        // Interior budget is 2: "ab" fills it exactly, so one 2-wide glyph is dropped
        // whole rather than squeezed into one column.
        assert_eq!(elide("ab你好", 5, Elide::Head), "ab...");
    }

    #[test]
    fn elide_tail_prefers_whole_path_components() {
        let p = "src/ui/handlers/runtime/bg_wake_tests.rs"; // 40 columns
        // 28 = "..." (3) + "/runtime/bg_wake_tests.rs" (25).
        assert_eq!(
            elide(p, 28, Elide::Tail { sep: Some('/') }),
            ".../runtime/bg_wake_tests.rs"
        );
        // 20 = "..." (3) + "/bg_wake_tests.rs" (17).
        assert_eq!(
            elide(p, 20, Elide::Tail { sep: Some('/') }),
            ".../bg_wake_tests.rs"
        );
    }

    #[test]
    fn elide_tail_degrades_when_no_component_fits() {
        let p = "src/ui/handlers/runtime/bg_wake_tests.rs";
        // Budget 12: even the 16-column basename is too wide, so the cut lands
        // mid-component and fills the budget.
        let out = elide(p, 12, Elide::Tail { sep: Some('/') });
        assert_eq!(out, "..._tests.rs");
        assert_eq!(unicode_width::UnicodeWidthStr::width(out.as_str()), 12);
    }

    #[test]
    fn elide_degenerate_budgets_never_panic() {
        assert_eq!(elide("abcdef", 3, Elide::Head), "...");
        assert_eq!(elide("abcdef", 1, Elide::Head), ".");
        assert_eq!(elide("你好", 1, Elide::Tail { sep: None }), ".");
    }

    #[test]
    fn elide_returns_empty_for_a_zero_budget() {
        // A 0-column budget holds nothing. Clamping the budget up to 1 handed
        // back a 1-column `.`, which exceeds `max_cols` and breaks the
        // "never exceeds `max_cols`" contract.
        assert_eq!(elide("abcdef", 0, Elide::Head), "");
        assert_eq!(elide("abcdef", 0, Elide::Tail { sep: Some('/') }), "");
        assert_eq!(elide("", 0, Elide::Head), "");
    }

    #[test]
    fn pad_cols_pads_in_display_columns_not_chars() {
        assert_eq!(pad_cols("ab", 5), "ab   ");
        // 2 CJK chars = 4 columns, so a 5-column cell needs 1 space — not 3.
        assert_eq!(pad_cols("你好", 5), "你好 ");
        // Zero-width text is padded from column 0.
        assert_eq!(pad_cols("", 3), "   ");
        // Already at or over budget: unchanged. `pad_cols` never truncates —
        // that is `elide`'s job, and slicing here would panic mid-char.
        assert_eq!(pad_cols("abcdef", 3), "abcdef");
        assert_eq!(pad_cols("你好你好", 3), "你好你好");
    }

    #[test]
    fn elide_tail_ignores_a_trailing_separator() {
        // A trailing `sep` yields an empty final component costing 0 columns.
        // Letting it alone satisfy the component check collapsed the row to a
        // bare `".../"`; it must fall through to the char-level tail instead.
        assert_eq!(
            elide("superlongname/", 9, Elide::Tail { sep: Some('/') }),
            "...gname/"
        );
        // When a real component does fit, the trailing `sep` is still kept.
        assert_eq!(
            elide("aaaa/bbbb/cccccccc/", 14, Elide::Tail { sep: Some('/') }),
            ".../cccccccc/"
        );
    }

    /// protects: the layout budget must measure what ratatui places. A keycap
    /// `1\u{FE0F}\u{20E3}` is one grapheme of 2 cells, but a char-wise sum
    /// counts it 1 — rows packed to `width` then overflow the pane and the
    /// tail is silently truncated at draw time (2026-12-08).
    /// fails_when: display_width counts a keycap as 1 cell.
    #[test]
    fn keycap_cluster_counts_two_cells() {
        assert_eq!(display_width("1\u{FE0F}\u{20E3}"), 2);
        assert_eq!(display_width("1\u{FE0F}"), 2);
        assert_eq!(display_width("2\u{FE0F}\u{20E3}"), 2);
        // Orphan marks are zero cells; plain text is unchanged.
        assert_eq!(display_width("\u{FE0F}\u{20E3}"), 0);
        assert_eq!(display_width("竞"), 2);
        assert_eq!(display_width("ab"), 2);
    }

    /// protects: every wrapped row fits the budget in ratatui's cell measure.
    /// fails_when: a row's `str::width` exceeds `width` (the keycap drift).
    #[test]
    fn plain_wrap_rows_fit_ratatui_cells() {
        let text = "1\u{FE0F}\u{20E3} 竞品/ —— 对标参照，不是自家产品";
        for width in 3..48 {
            for row in wrap(text, width) {
                assert!(
                    unicode_width::UnicodeWidthStr::width(row.as_str()) <= width,
                    "width {width} produced an over-budget row: {row:?}"
                );
            }
        }
    }

    /// protects: the styled wrap (markdown rows) obeys the same budget.
    /// fails_when: a styled row's `str::width` exceeds `width`.
    #[test]
    fn styled_wrap_rows_fit_ratatui_cells() {
        let line = Line::from(vec![
            Span::styled("1\u{FE0F}\u{20E3} ", Style::default()),
            Span::styled("竞品/", Style::default()),
            Span::styled(" —— 对标参照，不是自家产品", Style::default()),
        ]);
        for width in 3..48 {
            for (row, _) in wrap_line_rows(line.clone(), width) {
                let plain = row_text(&row);
                assert!(
                    unicode_width::UnicodeWidthStr::width(plain.as_str()) <= width,
                    "width {width} produced an over-budget row: {plain:?}"
                );
            }
        }
    }

    /// protects: the incremental cache wraps byte-for-byte like `wrap` even
    /// when deltas split a keycap cluster — the join can change its width
    /// (`1` + VS16 is 2 cells, not 1), so the tail cluster is re-measured
    /// across `extend` calls.
    /// fails_when: a chunked extend disagrees with `wrap`, or any row exceeds
    /// the budget in ratatui's cells.
    #[test]
    fn wrap_cache_matches_wrap_on_keycap_runs() {
        let text = "a 1\u{FE0F}\u{20E3} 1\u{FE0F}\u{20E3} end";
        for width in 3..12 {
            let expected = wrap(text, width);
            for row in &expected {
                assert!(
                    unicode_width::UnicodeWidthStr::width(row.as_str()) <= width,
                    "width {width} produced an over-budget row: {row:?}"
                );
            }
            let mut whole = WrapCache::new(width);
            whole.extend(text);
            assert_eq!(whole.lines(), expected.as_slice(), "whole-extend @{width}");
            let mut incr = WrapCache::new(width);
            for chunk in ["a 1\u{FE0F}", "\u{20E3} 1", "\u{FE0F}\u{20E3} end"] {
                incr.extend(chunk);
            }
            assert_eq!(incr.lines(), expected.as_slice(), "chunk-extend @{width}");
        }
    }
}
