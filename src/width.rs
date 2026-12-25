//! Column-width policy for layout budgeting.
//!
//! Terminals disagree about one class of glyphs: they draw single-width in a
//! Latin font and **double-width** in a CJK font. `unicode-width` counts them
//! 1, so a row packed to the strict count overflows the terminal on a CJK
//! font — the tail wraps, the grid shifts under the diff renderer, and the
//! static band (composer) is never repainted until `Ctrl+L`.
//!
//! Proven on this product's own machines (phi-agent-tui `render_tests/cjk_width.rs`,
//! session 20260908_a9f7a846 — "the accumulated drift wrapped rows and pushed
//! the composer off-screen"): `⏺ ✓ ● → … —` and friends render 2 there, while
//! box drawing (`─│`) and block elements (`█`) stay 1. The 2026-12-20
//! (`20261214_e0b4ca18`) input-box garble was killed by an em dash parked on
//! the last column.
//!
//! Layout budget therefore counts the disagreeing class as **2**: a row that
//! fits under this count fits on either font. The cost is wrap points a
//! column or two earlier on strict terminals — raggedness, never a shift.
//! "Never a shift" is enforced, not assumed: [`crate::paint`] lands glyphs in
//! the buffer at their budgeted width, so budget and placement cannot drift
//! (they did before, which zigzagged table borders — 20261225_83f75a6f).

use unicode_width::UnicodeWidthChar;

/// Symbols proven to render double-width under a CJK font (session
/// 20260908_a9f7a846). Box drawing/block elements are deliberately absent —
/// proven single-width there.
const CJK_FONT_DOUBLE: &[char] = &[
    '⏺', '⏸', '⏳', '✓', '✔', '✗', '✘', '●', '○', '→', '←', '⇒', '⇐', '⟳', '⚠', '❯', '×', '÷', '±',
    '≤', '≥', '≠', '≈', '≡', '…', '·', '—', '–', '•', '√', '§', '∑', '∏', '∫', '∂', '∇', '∞', '①',
    '▸',
];

/// Box drawing, block elements and braille: proven **1** column under the
/// same CJK fonts that double the class above (table rules and spinners are
/// drawn from these — budgeting them 2 buys nothing).
fn is_proven_narrow(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{259F}' | '\u{2800}'..='\u{28FF}')
}

/// Is `c` a glyph whose drawn width flips with the font?
///
/// Two sources agree: Unicode's *East Asian Ambiguous* class (strict 1 /
/// CJK 2 in `unicode-width`'s dual tables) and the empirically-proven list
/// above — the list catches what Unicode files as Neutral.
pub fn is_ambiguous(c: char) -> bool {
    if is_proven_narrow(c) {
        return false;
    }
    CJK_FONT_DOUBLE.contains(&c)
        || (UnicodeWidthChar::width(c) == Some(1) && UnicodeWidthChar::width_cjk(c) == Some(2))
}

/// Budgeted width of one char: ambiguous counts 2, combining/control 0,
/// everything else as `unicode-width` says.
///
/// Char-level: a VS16-promoted emoji (`1\u{FE0F}`) is measured by
/// [`str_width`] — only the string knows the promotion.
pub fn char_width(c: char) -> usize {
    match UnicodeWidthChar::width(c) {
        Some(0) | None => 0,
        Some(_) if is_ambiguous(c) => 2,
        Some(w) => w,
    }
}

/// Budgeted width of a string.
///
/// Starts from `unicode-width`'s **string** width — the only measure that
/// folds VS16/keycap promotion (`1\u{FE0F}\u{20E3}` is 2 cells, a char-wise
/// sum counts 1) — and adds one column per *standalone* ambiguous glyph
/// (a CJK font draws it 2; a promoted emoji is already counted 2).
///
/// Use this for every row budget (wrap, elide, status fitting). Mixing it
/// with `unicode-width` in one layout is how a row ends up longer than the
/// budget — keep the policy in one place.
pub fn str_width(s: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    let mut extra = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let promoted = chars.peek() == Some(&'\u{FE0F}');
        if !promoted && is_ambiguous(c) {
            extra += 1;
        }
    }
    s.width() + extra
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_and_wide_are_unchanged() {
        assert_eq!(char_width('a'), 1);
        assert_eq!(char_width('中'), 2);
        assert_eq!(char_width('　'), 2);
        assert_eq!(str_width("abc"), 3);
        assert_eq!(str_width("中文"), 4);
    }

    #[test]
    fn the_disagreeing_class_budgets_two() {
        // The 2026-12-20 incident row was killed by an em dash at the last
        // column; the 2026-09-08 chrome incident by the symbols below.
        for c in ['—', '…', '•', '→', '±', '×', '‘', '”', '✓', '⏺', '①'] {
            assert_eq!(char_width(c), 2, "U+{:04X} must budget 2", c as u32);
        }
    }

    #[test]
    fn proven_narrow_chrome_stays_one() {
        // Box drawing / blocks / braille: CJK mono fonts draw these 1-wide
        // (proven 2026-09-08) — table rules and spinners must not inflate.
        for c in ['━', '─', '█', '⠋', 'a'] {
            assert_eq!(char_width(c), 1, "U+{:04X} must budget 1", c as u32);
        }
        assert_eq!(char_width('中'), 2);
    }

    #[test]
    fn keycap_promotion_survives_the_surcharge() {
        // `str_width` starts from str::width, so the VS16/keycap rule is
        // kept; a promoted glyph must not also pay the ambiguous surcharge.
        assert_eq!(str_width("1\u{FE0F}\u{20E3}"), 2);
        assert_eq!(str_width("1\u{FE0F}"), 2);
    }

    #[test]
    fn combining_marks_stay_free() {
        assert_eq!(char_width('\u{0301}'), 0);
        assert_eq!(str_width("e\u{0301}"), 1);
    }

    #[test]
    fn a_row_budgeted_here_fits_under_either_font_policy() {
        // 10 em dashes: strict = 10, CJK = 20. Budgeting 2 per char is the
        // CJK count — never larger than any real terminal's render.
        let row = "—".repeat(10);
        assert_eq!(str_width(&row), 20);
    }
}
