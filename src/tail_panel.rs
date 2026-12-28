//! Stateless auto-scrolling tail window: a bordered panel showing the LAST
//! lines of an append-only wrapped buffer. The "scrolling" is a plain
//! `last(N)` slice — no scroll state to own — which is what makes this
//! reusable: any product holding a wrapped tail (LLM thinking, log tail,
//! child output) feeds it in and gets a live observation window.
//!
//! Contract: `lines` are LOGICAL lines — hard breaks only (newlines, record
//! boundaries), never width-wrap seams. The panel wraps them at its own body
//! width. A caller that pre-wraps at some other width is in breach: the
//! re-wrap below keeps each input line's seam, so the remnant of a wider
//! pre-wrap lands alone on its row and reads as broken words (2026-12-28).

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Widget},
};

/// The visible slice: the last `max` lines. No padding when the buffer is
/// shorter — callers size the panel for the steady state.
pub fn tail_window(lines: &[String], max: usize) -> &[String] {
    let start = lines.len().saturating_sub(max);
    &lines[start..]
}

/// Bordered auto-scrolling observation window over a wrapped tail.
/// Stateless: construct per frame and `f.render_widget(panel, area)`.
pub struct TailPanel<'a> {
    pub title: Line<'a>,
    /// Logical lines (hard breaks only); the panel wraps them at its body
    /// width. See the module contract — width-pre-wrapped input is a breach.
    pub lines: &'a [String],
    /// Style for the content lines (typically dim / italic).
    pub line_style: Style,
    /// Style for the border block (typically DarkGray).
    pub border_style: Style,
}

impl Widget for TailPanel<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let inner_h = area.height.saturating_sub(2) as usize; // top + bottom border
        let inner_w = area.width.saturating_sub(2) as usize; // left + right border
        // One inner pad column on each side: the border owns col 0 and the
        // body starts at col 2 — the transcript's text column when the panel
        // sits on the marker column. The wrap budget shrinks by both pads, so
        // a full-width line still stops short of the right border.
        let body_w = inner_w.saturating_sub(2);
        // Wrap the visible tail at the panel's body width under the shared
        // CJK-safe width policy — the body budget is the panel's own, so a
        // row can never cross the border (smoke 20261221_19136dd3: `—` in a
        // thought row). Input lines are logical (module contract), so each
        // wraps into a clean run of full rows.
        let window = tail_window(self.lines, inner_h);
        let wrapped: Vec<String> = if body_w == 0 {
            Vec::new()
        } else {
            window
                .iter()
                .flat_map(|l| crate::wrap::wrap(l, body_w))
                .collect()
        };
        let visible = tail_window(&wrapped, inner_h);
        let body: Vec<Line> = visible
            .iter()
            .map(|l| Line::from(Span::styled(l.as_str(), self.line_style)))
            .collect();
        // The title pads one space so it starts on the body's column (the
        // ratatui block puts titles at inner.x, the body sits one in).
        let mut title = self.title;
        title.spans.insert(0, Span::raw(" "));
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.border_style)
            .title(title);
        let inner = block.inner(area);
        block.render(area, buf);
        // Policy-width paint (not `Paragraph`): the wrap above budgets in
        // `crate::width` columns and the border must meet the content where
        // that budget put it — strict painting slid the row after every
        // ambiguous glyph (smoke 20261221_19136dd3: `—` crossing the border).
        let body_area = Rect {
            x: inner.x + 1,
            width: inner.width.saturating_sub(2),
            ..inner
        };
        crate::paint::paint_lines(buf, body_area, &body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    fn buffer_text(terminal: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn tail_window_returns_last_n() {
        let lines: Vec<String> = (0..10).map(|i| format!("l{i}")).collect();
        assert_eq!(
            tail_window(&lines, 3),
            ["l7".to_string(), "l8".to_string(), "l9".to_string()]
        );
        assert_eq!(tail_window(&lines, 20).len(), 10);
        assert!(tail_window(&lines, 0).is_empty());
        assert!(tail_window(&[], 4).is_empty());
    }

    #[test]
    fn panel_draws_title_border_and_last_lines() {
        let backend = ratatui::backend::TestBackend::new(30, 6); // inner height 4
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let lines: Vec<String> = (0..10).map(|i| format!("l{i}")).collect();
        terminal
            .draw(|f| {
                f.render_widget(
                    TailPanel {
                        title: Line::from("thinking · 3s"),
                        lines: &lines,
                        line_style: Style::default().add_modifier(Modifier::DIM),
                        border_style: Style::default(),
                    },
                    f.area(),
                );
            })
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("thinking · 3s"), "title missing:\n{text}");
        assert!(
            text.contains("╭"),
            "top border missing (ratatui 0.30 Rounded renders ╭ corner, not ┌):\n{text}"
        );
        assert!(text.contains("l9"), "last line visible:\n{text}");
        assert!(!text.contains("l0"), "early lines hidden:\n{text}");
        assert!(!text.contains("l5"), "beyond-window lines hidden:\n{text}");
    }

    #[test]
    fn body_lands_one_column_past_the_border() {
        // Inner pad: the border owns col 0, the pad col 1, the text starts at
        // col 2 — the transcript's text column when the border sits on the
        // marker column. fails_when: content hugs the border (`│l9`) or
        // drifts deeper than one pad column.
        let backend = ratatui::backend::TestBackend::new(30, 6);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let lines: Vec<String> = (0..10).map(|i| format!("l{i}")).collect();
        terminal
            .draw(|f| {
                f.render_widget(
                    TailPanel {
                        title: Line::from("t"),
                        lines: &lines,
                        line_style: Style::default(),
                        border_style: Style::default(),
                    },
                    f.area(),
                );
            })
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("│ l9"),
            "body must sit one pad column past the border:\n{text}"
        );
    }

    #[test]
    fn panel_empty_buffer_renders_border_only() {
        let backend = ratatui::backend::TestBackend::new(20, 4);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let empty: Vec<String> = Vec::new();
        terminal
            .draw(|f| {
                f.render_widget(
                    TailPanel {
                        title: Line::from("t"),
                        lines: &empty,
                        line_style: Style::default(),
                        border_style: Style::default(),
                    },
                    f.area(),
                );
            })
            .unwrap();
        // Must not panic; border present.
        let text = buffer_text(&terminal);
        assert!(
            text.contains("╰"),
            "bottom border missing (ratatui 0.30 Rounded renders ╰ corner, not └):\n{text}"
        );
    }

    #[test]
    fn panel_rewraps_overwide_lines_at_inner_width() {
        // Regression (smoke 20261221_19136dd3): a caller pre-wrapped at the
        // outer width let an ambiguous glyph sit on the last inner cell and
        // cross the right border. The panel re-wraps under the shared width
        // policy so both rows stay inside the frame.
        let backend = ratatui::backend::TestBackend::new(12, 4);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let lines = vec![format!("{}—", "a".repeat(9))];
        terminal
            .draw(|f| {
                f.render_widget(
                    TailPanel {
                        title: Line::from("t"),
                        lines: &lines,
                        line_style: Style::default(),
                        border_style: Style::default(),
                    },
                    f.area(),
                );
            })
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(
            // Body width = inner minus both pad columns (width 12 → 8).
            text.contains("aaaaaaaa"),
            "first wrapped row missing:\n{text}"
        );
        assert!(
            text.contains("—"),
            "ambiguous glyph dropped instead of wrapped:\n{text}"
        );
        for row in text.lines().filter(|r| !r.is_empty()) {
            assert!(
                row.starts_with('│') || row.starts_with('╭') || row.starts_with('╰'),
                "row lacks left border: {row:?}"
            );
            assert!(
                row.ends_with('│') || row.ends_with('╮') || row.ends_with('╯'),
                "row lacks right border: {row:?}"
            );
        }
    }

    #[test]
    fn panel_clips_overwide_lines_within_borders() {
        let backend = ratatui::backend::TestBackend::new(12, 4);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let lines = vec!["x".repeat(100), "short".to_string()];
        terminal
            .draw(|f| {
                f.render_widget(
                    TailPanel {
                        title: Line::from("t"),
                        lines: &lines,
                        line_style: Style::default(),
                        border_style: Style::default(),
                    },
                    f.area(),
                );
            })
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("short"),
            "later line visible after clip:\n{text}"
        );
        assert!(
            text.contains('╭') && text.contains('╰'),
            "borders intact:\n{text}"
        );
    }
}
