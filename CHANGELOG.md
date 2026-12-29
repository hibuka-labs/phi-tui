# Changelog

All notable changes to phi-tui.

## [Unreleased]

## [0.10.1] - 2026-12-29

### Fixed

- **Wide markdown table columns fold together instead of one grinding to
  three columns.** When one column was much wider than the rest, the shrink
  handed it the whole excess at once and bottomed it out at `MIN_COL_WIDTH`
  (one character per line) while its neighbours kept their natural width —
  a three-column table rendered its prose column three characters wide at
  any pane narrower than ~190 columns (session 20261229_5a939fdd). The
  columns are now capped at a common level (water-filling), so the fold is
  shared and the box still fills the budget.

## [0.9.0] - 2026-12-26

### Added

- **Diff lines carry syntax-token runs.** `DiffLine` holds in-line byte
  spans under a `TokenKind` taxonomy; an empty vec means plain text. The
  taxonomy is mechanism — mapping kinds to colors stays with the product
  theme.

- **The copy starts past the row's head chrome.** VisualMap rows record
  their head-chrome width (`lead_at`) and the copy starts past it: the row
  text keeps mirroring the display cell-for-cell, while markers and indents
  never reach the clipboard.

### Fixed

- **Budget-width painting keeps table columns on their grid.** The layout
  budget counts an East-Asian-Ambiguous glyph as two cells while ratatui
  paints by strict unicode-width (one), so every ambiguous glyph slid the
  rest of its row a column left of the padding math — markdown table
  borders zigzagged row to row. `paint_lines` now lands glyphs at their
  budgeted width (an ambiguous glyph reserves two cells and owns the second
  with a trailing space), `ForcedWidth` pins the reservation at the area
  edge and wherever the two width tables disagree, selection hit-testing
  reads the same metric, and the tail panel paints through the same path.

- **The composer budgets ambiguous glyphs like the wrap does** — a
  visual-height budget that disagreed with the wrap mis-sized the composer.

- **The tail panel pads one column inside each border**, so the body lands
  on the transcript's text column and the title pads to match.

- **The markdown renderer splits a glued table header back off** at the
  delimiter row's pipe count (a header the model glued onto the previous
  line used to render as literal pipes).

## [0.8.0] - 2026-12-25

### Added
- `render_markdown_with` takes the accent color so a product's theme recolors
  the markdown accent; the older entry points keep the default accent.

### Changed
- **The markdown accent is a theme slot, not ANSI Cyan.** Inline code, links,
  math and headings default to the periwinkle accent (`#C3C9FF`).

- **Code blocks drop the gutter bar for an indent + accent.** A bar painted
  into the grid rides along when the user copies the block, so the code block
  loses its `  │` gutter and its header line. A 4-space indent (columns stay
  put) and the accent color mark the block; a fenced language label stays,
  dim and barless. Quote bars are unchanged.

## [0.7.0] - 2026-12-13

### Added
- `line_row_count` for wrap/row-cache consumers


## [0.6.0] - 2026-12-04

### Added
- **The row cache, the dirty channels and the scrollback fuse.** `RowCache`
  materializes a line's rows on demand instead of keeping every row alive:
  the transcript can hold far more lines than it keeps rows, and the cache's
  budget decides how many. The dirty channels say WHICH part of the
  transcript changed, and the scrollback fuse keeps the tail from being
  recomputed on every turn.

- **A head+tail fold preview, and an elide that cuts the middle.** A long
  value can be shown as its head and its tail with the middle elided, which
  is the shape that keeps both ends readable; `elide_head_tail` is the
  function behind it.

- **Process rows and settled thought folds.** The line model can carry a
  process row (a run with its own output) and a thought that has settled
  into a fold — the display-axis groundwork the product shell renders on.

### Fixed
- **An elision cut never tears an emoji cluster.** A cut in the middle of a
  grapheme cluster produced a broken glyph; the cut now lands on a cluster
  boundary and pulls the marks that belong to the base character back in.
  Four tests pin it, one of them a probe of the probe (a whole keycap is not
  a false positive).

- **A seam-carrying no-output row leaves the hit policy to the product.** The
  library was deciding on the product's behalf whether a row with no output
  but a seam counts as a hit.

- **A row replace may re-render into a different row count.** Replacing a
  row is allowed to change how many rows it occupies; the layout no longer
  assumes a replacement is one-for-one.

## [0.5.1] - 2026-11-27

### Changed
- **Dual-licensed as MIT OR Apache-2.0.** The crate's license field now carries
  both, matching the rest of the family.
- **CI runs on every release platform.** Linux, macOS and Windows all build and
  test; a platform-primitive gate rejects hand-rolled `HOME` lookups.

## [0.5.0] - 2026-11-14

### Added
- **`LineKind::Notice` — an amber line for "look at this".** A red line means
  something broke; a warning that means "this needs you" is a different
  message and now wears its own face, so red keeps meaning "this failed".

### Changed
- **The markdown renderer moved into a module** (`markdown/table.rs`).
  Internal reorganization only — no API change, no behavior change.



## [0.4.0] - 2026-11-09

### Added
- **Selection is a character, not a line.** `selection.rs` models a
  selection point as a character anchor (`CharPoint { row, col }`) that snaps
  to the first cell of the glyph under the pointer, a click chain (single,
  double, triple), word runs, and block bounds — combining marks belong to
  their base character. `visual.rs` gained a three-dimensional seam model
  (`Break`, `Space`, `Glue`) so a wrapped line knows how its cells join.
- **`HistoryRing` — a fish-style history ring** with a draft slot, wrapping in
  both directions.

### Changed
- **A plan block that updates moves to the tail of the output.** The old
  block is removed (no residue, no blank line) and the new one is appended;
  the viewport absorbs the row shift through the content anchor, so a
  scrolled screen does not move.

## [0.3.0] — 2026-10-18

### Added
- Thought-fold duration is tracked from the first delta to the commit.

### Fixed
- Resize rewrap drops the previous wrap's stale tail exactly: old wrap
  continuation fragments no longer bleed into the new block (standalone rows
  next to a head are kept; wide chars handled).

## [0.2.0] — 2026-10-07

### Added

- Span-aware `wrap_line`, folded blocks, layout module
- `PopupList` widget with display-width elision
- Thinking-panel kit + VisualMap extraction
- Viewport: scroll-to-top pin + half-screen page step
- Mention: navigate into directories instead of selecting them

### Fixed

- Elide honors a zero budget; add `pad_cols`
- Completer Enter on a directory focuses its row
- CJK-width-safe output; smarter skill completer

## [0.1.0] — 2026-09-06

### Added

- Initial release: chat-style TUI components for LLM terminals, extracted
  from the phimint TUI (`src/ui/`) as a framework-free component crate.
- `lines`: the transcript line model (`OutputLine<S>`, `LineKind`,
  `ToolDetail`, `DiffHunk`) and the generic styled byte-range `SpanSpec<S>`.
- `transcript`: committed transcript buffer with an anchored, replaceable
  block (`replace_plan` / `clear_plan`) and width-change re-wrapping.
- `stream`: streaming-tail state machine (`TextDelta`/`ThoughtDelta`
  accumulation, incremental wrap cache, whole-line flush on structural
  events).
- `wrap`: CJK-aware hard-wrap (`wrap` / `one_line`) and the incremental
  `WrapCache` (O(new bytes) per frame instead of O(total)).
- `viewport`: scroll state machine (offset, follow-bottom, window range).
- `selection`: mouse-range selection + right-click copy menu state, taking
  plain text only (style- and line-model-blind).
- `markdown`: pulldown-cmark → ratatui `Line` renderer (markerless headings,
  horizontal rules, inline formatting, tables, LaTeX → Unicode).
- `picker` / `completer` / `mention`: the shared completion state machine and
  the `@` path completer (pure fs, no terminal dependency).
- `input`: multi-line `Composer` (Shift+Enter newline, paste-safe).
- `diff`: hand-written LCS line diff → hunks with unified headers.
- Examples: `chat-demo` (mini chat TUI), `picker-demo`.

[Unreleased]: https://github.com/hibuka-labs/phi-tui/compare/0.1.0...HEAD
[0.1.0]: https://github.com/hibuka-labs/phi-tui/releases/tag/v0.1.0
