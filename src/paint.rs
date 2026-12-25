//! Policy-width painting: glyphs land in the buffer at the width the layout
//! budgeted, so padded rows (tables, task rows, the caret) stay on their grid.
//!
//! The layout family budgets with [`crate::width::str_width`] (an
//! East-Asian-Ambiguous glyph — `→`, `—`, a curly quote — counts 2 columns).
//! ratatui paints by strict `unicode-width` (the glyph counts 1), so every
//! ambiguous glyph in a row slid the rest of that row one column left of where
//! the padding math put it: table borders zigzagged row to row (session
//! 20261225_83f75a6f). The drift shows on any terminal — a CJK font's
//! double-width draw only cancels it inside the run that ends at a border.
//!
//! Painting here mirrors [`ratatui::buffer::Buffer::set_stringn`] cell by
//! cell, except the advance is the budgeted width:
//!
//! - a wide grapheme (`中`, a promoted keycap) reserves 2 cells as usual;
//! - an ambiguous grapheme reserves 2 cells and carries a trailing space in
//!   its own symbol (`"→ "`). The space is what keeps the second column clean
//!   on strict-drawing fonts; on a CJK font the glyph fills both columns and
//!   the space lands one column right — the forced cursor resync at the next
//!   cell (a skipped continuation makes the backend issue `MoveTo`) overwrites
//!   it. At the area's right edge there is no next cell to overwrite with, so
//!   the edge case drops the space and pins the cell
//!   [`CellDiffOption::ForcedWidth`](ratatui::buffer::CellDiffOption) —
//!   placement there is still exact; only the strict-font second column is
//!   left to the terminal;
//! - any other budget/grapheme disagreement (two `unicode-width` tables in one
//!   dependency tree) is pinned the same way, so the diff's advance always
//!   equals the budget.

use ratatui::buffer::{Buffer, CellDiffOption, CellWidth};
use ratatui::layout::{Alignment, Rect};
use ratatui::text::Line;

use crate::width::str_width;

/// Paint `lines` into `buf` at `area`, one buffer row per line, clipping at
/// the area — the same contract as a plain `Paragraph` (no wrap, no block).
pub fn paint_lines(buf: &mut Buffer, area: Rect, lines: &[Line<'_>]) {
    for (i, line) in lines.iter().enumerate() {
        let y = area.y + i as u16;
        if y >= area.bottom() {
            break;
        }
        paint_line(buf, area.x, y, line, area.width);
    }
}

/// Paint one line at (`x`, `y`), at most `max_width` columns, and return the
/// column after the last one painted.
pub fn paint_line(buf: &mut Buffer, x: u16, y: u16, line: &Line<'_>, max_width: u16) -> u16 {
    let end = x.saturating_add(max_width).min(buf.area.right());
    if y >= buf.area.bottom() || x >= end {
        return x;
    }
    let line_width: u16 = line
        .spans
        .iter()
        .map(|s| str_width(s.content.as_ref()) as u16)
        .sum();
    let mut cursor = match line.alignment {
        Some(Alignment::Center) => x + (max_width / 2).saturating_sub(line_width / 2),
        Some(Alignment::Right) => x + max_width.saturating_sub(line_width),
        _ => x,
    };

    for styled in line.styled_graphemes(line.style) {
        let grapheme = styled.symbol;
        if grapheme.contains(char::is_control) {
            continue;
        }
        let budgeted = str_width(grapheme);
        if budgeted == 0 {
            continue;
        }
        let budgeted = budgeted as u16;
        if cursor + budgeted > end {
            return cursor;
        }
        cursor = paint_grapheme(buf, cursor, y, grapheme, styled.style, budgeted, end);
    }
    cursor
}

/// Paint one grapheme at `x`, returning the column after its reservation.
fn paint_grapheme(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    grapheme: &str,
    style: ratatui::style::Style,
    budgeted: u16,
    end: u16,
) -> u16 {
    let strict = grapheme.cell_width();
    // The budget reserves more than the buffer natively advances (an ambiguous
    // glyph): the second column needs owning. A trailing space in the cell
    // symbol owns it on strict-drawing fonts — unless that space would print
    // outside the area on a CJK font (it lands one column right there).
    let needs_filler = budgeted > strict && budgeted == 2 && strict == 1 && x + 2 < end;

    let symbol;
    let owned;
    let cell_symbol: &str = if needs_filler {
        owned = format!("{grapheme} ");
        symbol = owned.as_str();
        symbol
    } else {
        grapheme
    };

    buf[(x, y)].set_symbol(cell_symbol).set_style(style);
    if budgeted == 2 {
        // Continuation column: blank, skipped by the diff (the head's width
        // jumps past it) exactly like a wide glyph's trailing cell.
        buf[(x + 1, y)].reset();
    }
    if !needs_filler && strict != budgeted {
        // No filler to own the extra column (edge) or the advance itself is
        // contested (two width tables): pin the diff's advance to the budget.
        buf[(x, y)].set_diff_option(CellDiffOption::ForcedWidth(
            std::num::NonZeroU16::new(budgeted).expect("budgeted is non-zero"),
        ));
    }
    x + budgeted
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Style;
    use ratatui::text::Span;

    use crate::markdown::render_markdown_with_width;

    fn buffer(w: u16, h: u16) -> Buffer {
        Buffer::empty(Rect::new(0, 0, w, h))
    }

    /// The display string of one buffer row: each cell's symbol at its
    /// reserved width, continuation columns skipped (never printed).
    fn row_text(buf: &Buffer, y: u16) -> String {
        let mut out = String::new();
        let mut x = 0u16;
        while x < buf.area.width {
            out.push_str(buf[(x, y)].symbol());
            x += buf[(x, y)].cell_width().max(1);
        }
        out
    }

    /// Buffer columns whose cell symbol is exactly `needle`.
    fn cols_of(buf: &Buffer, y: u16, needle: &str) -> Vec<u16> {
        (0..buf.area.width)
            .filter(|&x| buf[(x, y)].symbol() == needle)
            .collect()
    }

    /// The session table (20261225_83f75a6f) — curly quotes (via smart
    /// punctuation) and arrows in cells. Every `│` of one column must land on
    /// one column across rows, whatever the surrounding glyphs.
    const SESSION_TABLE: &str = "| # | 问题 | 位置 | 状态 |\n\
        |---|---|---|---|\n\
        | 1 | 工具描述仍指引模型调用 `search`，但 `search` 已于 2026-12-20 撤下 | `src/tools/repomap.rs:36-37` vs `src/agent/faces/mod.rs:59-61` | 已确认 |\n\
        | 2 | code-intel README 陈旧：说 \"Rust + 6 more\"（实为 10）、说 | `code-intel/README.md:20-21` | 已确认 |\n\
        | 3 | 诊断探针只挂 EditTool → `code_cell`，\"隐藏代码检查\"有漏洞 | `phi-agent/src/agent/builder.rs:275-278` | 已确认 |\n\
        | 8 | `Composer::visual_height` 用严格 `unicode-width` → CJK | `render/mod.rs:50-52` | 已确认 |\n";

    #[test]
    fn table_column_separators_land_on_one_column_per_column() {
        let lines = render_markdown_with_width(SESSION_TABLE, Some(120));
        let mut buf = buffer(120, lines.len() as u16);
        let area = buf.area;
        paint_lines(&mut buf, area, &lines);

        // One column of `│` per table column boundary — each boundary's x
        // positions must be a singleton across every painted row.
        let mut per_col: Vec<Vec<u16>> = Vec::new();
        for y in 0..buf.area.height {
            for (slot, x) in cols_of(&buf, y, "│").into_iter().enumerate() {
                if per_col.len() <= slot {
                    per_col.push(Vec::new());
                }
                per_col[slot].push(x);
            }
        }
        assert!(per_col.len() >= 4, "expected the box frame: {:?}", per_col);
        for (slot, xs) in per_col.iter().enumerate() {
            let first = xs[0];
            assert!(
                xs.iter().all(|x| *x == first),
                "column separator {slot} zigzags: {xs:?}\n{}",
                (0..buf.area.height)
                    .map(|y| row_text(&buf, y))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
    }

    #[test]
    fn strict_font_shows_the_budgeted_gap_but_never_a_shift() {
        // `→` budgets 2 columns; a Latin font draws 1. The cell symbol is
        // `"→ "` — arrow plus the space that owns the second column.
        let mut buf = buffer(10, 1);
        paint_line(&mut buf, 0, 0, &Line::from("a→b"), 10);
        assert_eq!(row_text(&buf, 0).trim_end(), "a\u{2192} b");
    }

    #[test]
    fn wide_glyphs_keep_their_two_cells_without_a_filler() {
        let mut buf = buffer(10, 1);
        paint_line(&mut buf, 0, 0, &Line::from("中a"), 10);
        assert_eq!(buf[(0, 0)].symbol(), "中");
        assert_eq!(buf[(1, 0)].symbol(), " "); // continuation (blank)
        assert_eq!(buf[(2, 0)].symbol(), "a");
    }

    #[test]
    fn the_edge_drops_the_space_and_forces_the_reservation() {
        // The filler's space would print outside the area on a CJK font (it
        // lands one column right there) — at the edge the reservation is kept
        // by ForcedWidth instead.
        let mut buf = buffer(3, 1);
        paint_line(&mut buf, 0, 0, &Line::from("a→"), 3);
        assert_eq!(buf[(1, 0)].symbol(), "\u{2192}");
        assert_eq!(
            buf[(1, 0)].diff_option,
            CellDiffOption::ForcedWidth(std::num::NonZeroU16::new(2).unwrap())
        );
        assert_eq!(buf[(2, 0)].symbol(), " "); // continuation, never printed
    }

    #[test]
    fn plain_text_matches_the_strict_paint_byte_for_byte() {
        // ASCII and CJK take the ratatui path unchanged: no filler, no
        // forced width — the policy only touches the disagreeing class.
        for text in ["hello world", "中文串起来的文本", "a中b混c合d"] {
            let line = Line::from(Span::styled(text, Style::default()));
            let mut ours = buffer(40, 1);
            let mut strict = buffer(40, 1);
            let area = ours.area;
            paint_line(&mut ours, 0, 0, &line, 40);
            strict.set_line(0, 0, &line, 40);
            for x in 0..area.width {
                assert_eq!(
                    ours[(x, 0)].symbol(),
                    strict[(x, 0)].symbol(),
                    "{text:?} diverges at column {x}"
                );
            }
        }
    }
}
