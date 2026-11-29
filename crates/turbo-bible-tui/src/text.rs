//! Small text-shaping helpers shared by the reading view and the splash.

use unicode_linebreak::linebreaks;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Terminal display width of `s`, in cells: wide (CJK/fullwidth) glyphs count
/// as 2 and zero-width/combining marks as 0. This is the correct measure when
/// laying text into a fixed-column grid — `str::chars().count()` over-counts
/// wide glyphs, so padding and wrapping derived from it misalign any non-Latin
/// text (e.g. an imported CJK translation). For the bundled Latin translations
/// `display_width == chars().count()`, so this is a no-op for shipped content.
pub fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Wrap at Unicode line-break opportunities where possible, falling back to
/// grapheme boundaries for an oversized segment. The slices partition the
/// input exactly: punctuation and whitespace belong to one row or the next.
pub fn word_wrap(text: &str, max_width: usize) -> Vec<String> {
    if max_width == 0 || text.is_empty() {
        return vec![text.to_owned()];
    }
    let mut breaks = linebreaks(text).peekable();
    let graphemes: Vec<_> = text
        .grapheme_indices(true)
        .map(|(start, grapheme)| {
            let end = start + grapheme.len();
            while breaks.peek().is_some_and(|&(offset, _)| offset < end) {
                breaks.next();
            }
            let can_break = breaks.peek().is_some_and(|&(offset, _)| offset == end);
            (end, display_width(grapheme), can_break)
        })
        .collect();

    let mut lines = Vec::new();
    let mut start = 0;
    let mut start_byte = 0;
    while start < graphemes.len() {
        let mut width = 0;
        let mut end = start;
        let mut last_break = None;
        while let Some(&(_, cells, can_break)) = graphemes.get(end) {
            // A grapheme wider than the entire pane still gets its own row.
            if end > start && width + cells > max_width {
                break;
            }
            width += cells;
            end += 1;
            if can_break {
                last_break = Some(end);
            }
        }
        if end < graphemes.len() {
            end = last_break.unwrap_or(end);
        }
        let end_byte = graphemes[end - 1].0;
        lines.push(text[start_byte..end_byte].to_owned());
        start = end;
        start_byte = end_byte;
    }
    lines
}

/// Lowercase `s` and strip the Latin diacritics present in the corpus, so an
/// un-accented query resolves the same way FTS5 search does. The Find index is
/// built `tokenize='unicode61 remove_diacritics 1'`, which folds both case and
/// diacritics; Goto and the splash book filter call this so typing the plain
/// ASCII form (`genesis`, `joao`) reaches accented book names (`Génesis`,
/// `João`) instead of dead-ending where search succeeds.
///
/// Dependency-free by deliberate choice — the project keeps a minimal
/// dependency tree, so this is a hand-rolled `char` map over the Latin-1 /
/// Latin Extended marks the bundled translations actually carry rather than a
/// full Unicode normalization pass.
#[must_use]
pub fn fold_diacritics(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_diacritics_strips_latin_accents() {
        assert_eq!(fold_diacritics("Génesis"), "genesis");
        assert_eq!(fold_diacritics("João"), "joao");
        assert_eq!(fold_diacritics("Éxodo"), "exodo");
        assert_eq!(fold_diacritics("Números"), "numeros");
    }

    #[test]
    fn fold_diacritics_passes_ascii_through() {
        assert_eq!(fold_diacritics("John"), "john");
    }

    #[test]
    fn wraps_long_paragraph() {
        let out = word_wrap("the quick brown fox jumps", 10);
        assert!(out.iter().all(|l| l.chars().count() <= 10));
        assert_eq!(out.concat(), "the quick brown fox jumps");
    }

    #[test]
    fn preserves_words_longer_than_width() {
        let out = word_wrap("supercalifragilistic", 5);
        assert_eq!(out, ["super", "calif", "ragil", "istic"]);
    }

    #[test]
    fn wrap_preserves_mixed_text_and_grapheme_boundaries() {
        let text = "  神說：「Cafe\u{301}  👩‍👩‍👧‍👧你好。」　";
        for width in 2..=20 {
            let lines = word_wrap(text, width);
            assert_eq!(lines.concat(), text);
            assert!(lines.iter().all(|line| display_width(line) <= width));
            assert_eq!(
                lines
                    .iter()
                    .flat_map(|s| s.graphemes(true))
                    .collect::<Vec<_>>(),
                text.graphemes(true).collect::<Vec<_>>(),
            );
        }
    }

    #[test]
    fn cjk_wrap_prefers_breaks_that_keep_punctuation_with_its_text() {
        assert_eq!(
            word_wrap("神说：「你好。」", 8),
            ["神说：", "「你", "好。」"]
        );
    }

    #[test]
    fn zero_width_returns_input() {
        let out = word_wrap("a b c", 0);
        assert_eq!(out, vec!["a b c".to_string()]);
    }

    #[test]
    fn display_width_counts_wide_glyphs_as_two() {
        assert_eq!(display_width("abc"), 3);
        // Two fullwidth CJK ideographs occupy four terminal cells.
        assert_eq!(display_width("世界"), 4);
    }

    #[test]
    fn wraps_by_display_width_not_char_count() {
        // "世界" and "你好" are width 4 each: 4 + 1 + 4 = 9 > 7, so they wrap.
        // A char-count metric would see 2 + 1 + 2 = 5 and wrongly keep them on
        // one (visually overflowing) line.
        let out = word_wrap("世界 你好", 7);
        assert_eq!(out, ["世界 你", "好"]);
    }
}
