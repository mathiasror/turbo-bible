//! Build the visual representation of a chapter: interleave headings, inject
//! footnote markers, and produce a `Vec<Line>` ready for ratatui.

use std::collections::HashSet;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use crate::db::Passage;
use crate::text::{display_width, word_wrap};
use crate::theme;
use crate::worddiff::PaneDiff;

/// One line on screen, tagged with the verse it belongs to (if any).
#[derive(Debug, Clone)]
pub struct RenderedLine {
    pub line: Line<'static>,
    /// Verse number this line belongs to (0 if it's a heading or blank).
    pub verse: i64,
}

const VERSE_NUM_WIDTH: usize = 3;
/// One-cell gutter (cursor ▸ / bookmark ★ / blank) before the verse number.
const GUTTER_WIDTH: usize = 1;
/// Gutter + number column + two-space gap — the chrome before the verse body
/// on the first line, and the hanging indent of wrapped continuation lines so
/// they align under the body, not the number.
const VERSE_PREFIX: usize = GUTTER_WIDTH + VERSE_NUM_WIDTH + 2;
/// Horizontal padding inside the verse panel so prose doesn't run flush to the
/// inner border. The full-row highlight still spans border-to-border (the pad
/// cells carry the row background); only the text is inset.
const PANEL_PAD: usize = 1;
/// Maximum readable text-column width. Caps the verse body even when the pane
/// is wider (≥120 cols with the sidebar on), keeping lines in the comfortable
/// ~50–70 char range for sustained reading. The row fill still spans the pane.
const MAX_BODY_WIDTH: usize = 70;
/// Stand-in for an intentionally-empty verse (critical-text omission). Rendered
/// italic so the bare verse number reads as an editorial gap, not a broken
/// render (issue #66, finding #3).
const OMITTED_PLACEHOLDER: &str = "(omitted)";
/// Extra left inset applied to the verse body in poetry passages (see
/// [`crate::poetry`]). A flat, whole-verse indent that sets poetry apart from
/// prose — we have no intra-verse line data to lay out true poetic lines. The
/// verse number stays in its gutter column; only the body and its hanging
/// indent shift right, and the wrap column narrows to match.
///
/// Tuned to 3 cells: a 2-cell inset was technically applied but read as a
/// numbering artifact in review — against a single-digit Psalm verse number it
/// was hard to tell apart from the right-aligned gutter. 3 cells reads as a
/// deliberate step-in while staying clear of the ~4-cell threshold where a flat
/// inset starts to look like a block quote.
const POETRY_INDENT: usize = 3;

/// Per-verse row treatment. `Selected` (the brightest-cyan visual-selection
/// slab) outranks `Cursor` so entering visual mode — which makes the cursor
/// verse a one-verse selection — lights it immediately instead of leaving it
/// on the calmer cursor teal. `Peer` is the passive cross-pane cue (an
/// unfocused compare pane echoing the focused pane's cursor verse); it ranks
/// below the local cursor/selection so a pane's own state always wins on the
/// rare row where both coincide.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Selected,
    Cursor,
    Peer,
    Idle,
}

/// Render a chapter with no word-diff overlay (the single-pane path, and every
/// test). A thin wrapper over [`render_passage_with_diff`].
pub fn render_passage(
    p: &Passage,
    cursor_verse: i64,
    selection: Option<(i64, i64)>,
    bookmarked: &std::collections::BTreeSet<i64>,
    peer_verse: Option<i64>,
    wrap_width: u16,
) -> Vec<RenderedLine> {
    render_passage_with_diff(
        p,
        cursor_verse,
        selection,
        bookmarked,
        peer_verse,
        wrap_width,
        None,
    )
}

/// As [`render_passage`], but with an optional per-pane word-diff overlay:
/// `diff` maps a verse number to the case-folded word keys that diverge from
/// the other same-language compare panes (see [`crate::worddiff`]). Those words
/// are lit in the `diff_word` tier; `None` (or an empty set) renders exactly as
/// the no-diff path.
#[allow(
    clippy::too_many_lines,
    reason = "weaves verse/heading/marker/gutter state — splitting per concern \
              would force the shared `out`, `headings_by_anchor`, and per-verse \
              context across helper signatures without a meaningful gain."
)]
pub fn render_passage_with_diff(
    p: &Passage,
    cursor_verse: i64,
    selection: Option<(i64, i64)>,
    bookmarked: &std::collections::BTreeSet<i64>,
    peer_verse: Option<i64>,
    wrap_width: u16,
    diff: Option<&PaneDiff>,
) -> Vec<RenderedLine> {
    let mut out: Vec<RenderedLine> = Vec::new();

    // Whole-verse left inset for poetry passages. 0 for prose, so the prose
    // layout is byte-for-byte unchanged.
    let poetry_indent = if crate::poetry::is_poetic(&p.book_code, p.chapter) {
        POETRY_INDENT
    } else {
        0
    };

    let heading_style = Style::new()
        .fg(theme::bright_white())
        .bg(theme::blue())
        .add_modifier(Modifier::BOLD);
    // Three-tier row palette, period-correct Turbo Vision:
    //   idle:     blue pane bg, light_grey body, full yellow num
    //   cursor:   darker-teal bg, bright_white body — NOT bold: a bold white
    //             slab drew too much attention against the calm pane. The teal
    //             fill, the ▸ gutter arrow, and the inverse-video yellow number
    //             chip already mark the active row, so the body stays
    //             regular-weight (still bright_white, so it reads as active).
    //   selected: brightest-cyan slab, black BOLD body/num — the classic TV
    //             reverse-video selection, and the loudest row in the pane
    let verse_num_style = |kind: RowKind| match kind {
        RowKind::Cursor => Style::new()
            .fg(theme::cursor_row_bg())
            .bg(theme::yellow())
            .add_modifier(Modifier::BOLD),
        RowKind::Selected => Style::new()
            .fg(theme::black())
            .bg(theme::selection_bg())
            .add_modifier(Modifier::BOLD),
        // Peer keeps the idle yellow-on-its-own-fill number so the verse-number
        // scanning rhythm survives; only the row fill (below) shifts to the dim
        // peer teal.
        RowKind::Peer => Style::new()
            .fg(theme::yellow())
            .bg(theme::peer_row_bg())
            .add_modifier(Modifier::BOLD),
        RowKind::Idle => Style::new()
            .fg(theme::yellow())
            .bg(theme::blue())
            .add_modifier(Modifier::BOLD),
    };
    let verse_text_style = |kind: RowKind| match kind {
        RowKind::Cursor => Style::new()
            .fg(theme::bright_white())
            .bg(theme::cursor_row_bg()),
        RowKind::Selected => Style::new()
            .fg(theme::black())
            .bg(theme::selection_bg())
            .add_modifier(Modifier::BOLD),
        // Peer body stays light_grey (same as idle) so the dim teal fill is the
        // only signal — it's a passive locator, not a focus state.
        RowKind::Peer => Style::new()
            .fg(theme::light_grey())
            .bg(theme::peer_row_bg()),
        RowKind::Idle => Style::new().fg(theme::light_grey()).bg(theme::blue()),
    };

    // Pre-bucket headings by `before_verse`.
    let mut headings_by_anchor: std::collections::BTreeMap<i64, Vec<&crate::db::Heading>> =
        std::collections::BTreeMap::new();
    for h in &p.headings {
        headings_by_anchor
            .entry(h.before_verse)
            .or_default()
            .push(h);
    }

    // Single blank above the first verse so verse 1 doesn't sit flush against
    // the top border. The border title already shows `Book Chapter ── Trans`,
    // so we don't repeat the chapter banner in the body.
    out.push(rl_blank());

    for v in &p.verses {
        // Any headings that anchor before this verse get printed here.
        if let Some(hs) = headings_by_anchor.remove(&v.number) {
            let mut emitted = false;
            for h in hs {
                // Parallel-passage refs (style `r`) live in the sidebar, not
                // in the reading flow.
                if h.style == "r" {
                    continue;
                }
                if !emitted {
                    if !out.last().is_none_or(is_blank) {
                        out.push(rl_blank());
                    }
                    emitted = true;
                }
                out.push(RenderedLine {
                    line: Line::from(vec![
                        Span::styled(" ".repeat(PANEL_PAD), heading_style),
                        Span::styled(h.text.clone(), heading_style),
                    ]),
                    verse: 0,
                });
            }
            if emitted {
                out.push(rl_blank());
            }
        }

        let in_selection = selection.is_some_and(|(s, e)| v.number >= s && v.number <= e);
        let is_cursor_verse = v.number == cursor_verse;
        let is_peer_verse = peer_verse == Some(v.number);
        // Row treatment. `Selected` outranks `Cursor` so pressing `v` (which
        // makes the cursor verse a one-verse selection) lights it immediately
        // as the brightest-cyan slab; the cursor keeps its ▸ glyph so anchor
        // and cursor stay distinguishable inside a range. In normal mode
        // `selection` is None, so the cursor falls through to the teal tier.
        // `Peer` (the cross-pane cue, only ever set for unfocused panes) ranks
        // last so a pane's own cursor/selection always wins where they overlap.
        let kind = if in_selection {
            RowKind::Selected
        } else if is_cursor_verse {
            RowKind::Cursor
        } else if is_peer_verse {
            RowKind::Peer
        } else {
            RowKind::Idle
        };
        let show_cursor_arrow = is_cursor_verse;
        // Gutter, number, body, marker and right-edge padding share this bg so
        // each row reads as one continuous bar (the cursor's number chip is the
        // one intentional exception — see verse_num_style).
        let row_bg = match kind {
            RowKind::Selected => theme::selection_bg(),
            RowKind::Cursor => theme::cursor_row_bg(),
            RowKind::Peer => theme::peer_row_bg(),
            RowKind::Idle => theme::blue(),
        };
        // Footnote/xref markers (* / +) are secondary metadata: dim and never
        // bold so they don't compete with prose. light_grey reads quietly on
        // the blue pane and the teal cursor row; the brightest-cyan selection
        // needs black to stay legible (light_grey washes out on #55ffff).
        let marker_fg = match kind {
            RowKind::Selected => theme::black(),
            _ => theme::light_grey(),
        };
        let marker_style = Style::new().fg(marker_fg).bg(row_bg);
        // Gutter glyph (1 col): the cursor's ▸ pointer survives even inside a
        // visual selection, so anchor (blank gutter) and cursor (▸) stay
        // distinguishable on the same brightest-cyan fill. Non-cursor
        // selection rows leave the gutter blank — the fill marks the extent.
        // Bookmark star and idle space unchanged.
        let (gutter_glyph, gutter_style) = if show_cursor_arrow {
            let fg = if kind == RowKind::Selected {
                theme::black()
            } else {
                theme::bright_white()
            };
            (
                "\u{25B8}",
                Style::new().fg(fg).bg(row_bg).add_modifier(Modifier::BOLD),
            )
        } else if kind == RowKind::Selected
            && selection
                .is_some_and(|(s, e)| s != e && v.number == if cursor_verse == s { e } else { s })
        {
            // Anchor (fixed) end of a multi-verse selection — a subtle ┃ tick so
            // it reads as distinct from the moving cursor (▸) end.
            (
                "\u{2503}",
                Style::new()
                    .fg(theme::dark_grey())
                    .bg(theme::selection_bg()),
            )
        } else if kind == RowKind::Selected {
            (" ", Style::new().bg(theme::selection_bg()))
        } else if bookmarked.contains(&v.number) {
            // `row_bg` (not a hardcoded blue) so a bookmarked verse that's also
            // the peer-cued row keeps the dim teal fill under its ★.
            ("\u{2605}", Style::new().fg(theme::yellow()).bg(row_bg))
        } else {
            (" ", Style::new().bg(row_bg))
        };
        // Just the right-aligned number; the two-space gutter gap is a separate
        // span below so it carries the row bg, not the (cursor) number chip's
        // yellow — keeping the chip tight to its digits.
        let num_str = format!("{:>width$}", v.number, width = VERSE_NUM_WIDTH);

        let mut markers = String::new();
        if v.footnote_count > 0 {
            markers.push('*');
        }
        if v.xref_note_count > 0 {
            markers.push('+');
        }

        // Fold embedded line breaks and tabs into display spaces. All other
        // whitespace stays in the wrapped body, and the DB text is untouched.
        let text = v.text.as_str();
        let text: std::borrow::Cow<'_, str> = if text.contains(['\r', '\n', '\t']) {
            text.replace("\r\n", " ")
                .replace(['\r', '\n', '\t'], " ")
                .into()
        } else {
            text.into()
        };
        let number_width = display_width(&num_str);
        let prefix_width =
            PANEL_PAD + VERSE_PREFIX + number_width.saturating_sub(VERSE_NUM_WIDTH) + poetry_indent;
        let width = usize::from(wrap_width);
        let stacked = width < prefix_width + 2;
        let indent = if stacked { 0 } else { prefix_width };
        let body_w = width.saturating_sub(indent).min(MAX_BODY_WIDTH);
        let omitted = text.is_empty();
        let body = if omitted { OMITTED_PLACEHOLDER } else { &text };
        let mut chunks: Vec<_> = word_wrap(body, body_w)
            .into_iter()
            .map(|body| (body, String::new()))
            .collect();
        if !markers.is_empty() {
            let (last_body, last_markers) = chunks.last_mut().expect("verse has a row");
            if display_width(last_body) + 1 + markers.len() <= body_w {
                *last_markers = format!(" {markers}");
            } else {
                chunks.extend(
                    word_wrap(&markers, body_w)
                        .into_iter()
                        .map(|marker| (String::new(), marker)),
                );
            }
        }

        // First chunk owns the verse-number prefix; later chunks indent
        // under it. Splitting the loop lets us move `num_str` into the
        // first span instead of cloning it.
        let body_style = verse_text_style(kind);
        // Word-diff overlay: the case-folded keys that diverge from the other
        // compare panes for this verse. Suppressed on a Selected row — the
        // brightest-cyan selection slab owns that row, and a cyan-on-cyan
        // emphasis would be illegible on it. `None`/empty ⇒ the body renders as
        // a single span, byte-for-byte the no-diff layout.
        let divergent: Option<&HashSet<String>> = if kind == RowKind::Selected {
            None
        } else {
            diff.and_then(|d| d.get(&v.number))
                .filter(|s| !s.is_empty())
        };
        // A diverging word keeps the row fill but switches to the `diff_word`
        // fg and goes bold, so it pops without a competing background.
        let diff_style = body_style
            .fg(theme::diff_word())
            .add_modifier(Modifier::BOLD);
        // Left panel inset; the highlight bar still reaches the border because
        // the pad cell carries the row bg.
        let pad_style = Style::new().bg(row_bg);
        let mut push_line = |mut spans: Vec<Span<'static>>, body: &str, tail: &str| {
            // An omitted-verse placeholder rides in italic so it reads as an
            // editorial note rather than scripture text.
            let chunk_body_style = if omitted {
                body_style.add_modifier(Modifier::ITALIC)
            } else {
                body_style
            };
            push_body_spans(&mut spans, body, chunk_body_style, diff_style, divergent);
            if !tail.is_empty() {
                spans.push(Span::styled(tail.to_string(), marker_style));
            }
            // Highlighted rows (cursor or in-selection) pad to the full
            // wrap width so the row fill runs unbroken to the pane's right
            // edge — otherwise the highlight stops at the last word and
            // the row reads as a ragged tag instead of a clean bar.
            if kind != RowKind::Idle {
                let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
                let pad = (wrap_width as usize).saturating_sub(used);
                if pad > 0 {
                    spans.push(Span::styled(" ".repeat(pad), body_style));
                }
            }
            out.push(RenderedLine {
                line: Line::from(spans),
                verse: v.number,
            });
        };
        let number_style = verse_num_style(kind);
        if stacked {
            let number = v.number.to_string();
            let prefix = if width > display_width(&number) {
                gutter_glyph
            } else {
                ""
            };
            push_line(
                vec![
                    Span::styled(prefix, gutter_style),
                    Span::styled(number, number_style),
                ],
                "",
                "",
            );
        }
        for (index, (body, tail)) in chunks.iter().enumerate() {
            let prefix = if index == 0 && !stacked {
                vec![
                    Span::styled(" ".repeat(PANEL_PAD), pad_style),
                    Span::styled(gutter_glyph, gutter_style),
                    Span::styled(num_str.clone(), number_style),
                    Span::styled(" ".repeat(2 + poetry_indent), pad_style),
                ]
            } else {
                vec![Span::styled(" ".repeat(indent), body_style)]
            };
            push_line(prefix, body, tail);
        }
    }

    out
}

/// Push the verse body onto `spans`, lighting the words whose case-folded form
/// is in `divergent` (the cross-pane word diff) in `diff_style` and leaving
/// everything else — agreeing words, punctuation, spaces — in `body_style`.
///
/// Tokenizes with the same UAX #29 word boundaries as [`crate::worddiff`], so
/// the two agree on what a word is. Each wrapped chunk is tokenized
/// independently, which is why the diff is positionless (a set membership test)
/// rather than offset-mapped across the wrap.
fn push_body_spans(
    spans: &mut Vec<Span<'static>>,
    body: &str,
    body_style: Style,
    diff_style: Style,
    divergent: Option<&HashSet<String>>,
) {
    let Some(divergent) = divergent else {
        spans.push(Span::styled(body.to_string(), body_style));
        return;
    };
    let mut last = 0usize;
    for (start, word) in body.unicode_word_indices() {
        if !divergent.contains(&word.to_lowercase()) {
            continue;
        }
        if start > last {
            spans.push(Span::styled(body[last..start].to_string(), body_style));
        }
        let end = start + word.len();
        spans.push(Span::styled(body[start..end].to_string(), diff_style));
        last = end;
    }
    if last < body.len() {
        spans.push(Span::styled(body[last..].to_string(), body_style));
    }
}

/// Find the first line index that belongs to a given verse, for scroll
/// targeting. Returns 0 if no match.
pub fn line_index_for_verse(lines: &[RenderedLine], verse: i64) -> usize {
    lines.iter().position(|rl| rl.verse == verse).unwrap_or(0)
}

/// The vertical scroll offset (index of the top visible rendered line) the
/// reading pane uses to keep `cursor_line` about a third of the way down a
/// `viewport`-row window over a chapter of `rendered_len` lines. Extracted so
/// the draw ([`crate::ui::passage::PassageView`]) and the mouse hit-test
/// ([`verse_at_screen_row`]) agree on which line sits at the pane's top edge.
#[must_use]
pub fn scroll_offset(rendered_len: usize, cursor_line: usize, viewport: usize) -> usize {
    cursor_line
        .saturating_sub(viewport / 3)
        .min(rendered_len.saturating_sub(viewport))
}

/// Clamp a continuation offset when the viewport has been rewrapped.
fn cursor_line_at(rendered: &[RenderedLine], verse: i64, continuation: usize) -> usize {
    let first = line_index_for_verse(rendered, verse);
    let height = rendered[first..]
        .iter()
        .take_while(|line| line.verse == verse)
        .count();
    first + continuation.min(height.saturating_sub(1))
}

/// The draw and mouse hit-test must use the same visual scroll anchor.
pub fn passage_scroll(
    rendered: &[RenderedLine],
    verse: i64,
    continuation: usize,
    viewport: usize,
) -> usize {
    let cursor = cursor_line_at(rendered, verse, continuation);
    scroll_offset(rendered.len(), cursor, viewport)
}

/// Map an absolute terminal `click_row` back to the verse it lands on, given a
/// pane whose text interior starts at screen row `content_top` and is scrolled
/// by `scroll` rendered lines. A click on a heading/blank row snaps to the
/// nearest verse (scanning downward first). Returns `None` when the row is
/// above the interior or past the last rendered line — e.g. the empty space
/// below a short chapter — so the caller can leave the cursor put.
#[must_use]
pub fn verse_at_screen_row(
    rendered: &[RenderedLine],
    scroll: usize,
    content_top: u16,
    click_row: u16,
) -> Option<i64> {
    if click_row < content_top {
        return None;
    }
    let idx = scroll + usize::from(click_row - content_top);
    if idx >= rendered.len() {
        return None;
    }
    nearest_verse(rendered, idx, true)
}

/// The verse the cursor should land on after paging `line_delta` rendered rows
/// (negative scrolls up) from `from_verse`, given this chapter's layout at
/// `wrap_width`. This is vim `Ctrl-D` / `Ctrl-F` semantics: a "page" is a span
/// of on-screen *lines*, so a verse that wraps to several rows counts for its
/// full height rather than as a single step — the whole point of sizing the
/// jump to the viewport instead of a fixed verse count. Heading and blank rows
/// (`verse == 0`) resolve to the nearest real verse in the direction of travel.
///
/// Returns `from_verse` unchanged when the passage renders no rows.
#[must_use]
pub fn verse_after_paging(
    passage: &Passage,
    from_verse: i64,
    continuation: usize,
    wrap_width: u16,
    line_delta: i64,
) -> (i64, usize) {
    let empty = std::collections::BTreeSet::new();
    let rendered = render_passage(passage, from_verse, None, &empty, None, wrap_width);
    if rendered.is_empty() || line_delta == 0 {
        return (from_verse, continuation);
    }
    let from = cursor_line_at(&rendered, from_verse, continuation);
    let target = from
        .saturating_add_signed(isize::try_from(line_delta).unwrap_or(if line_delta < 0 {
            isize::MIN
        } else {
            isize::MAX
        }))
        .min(rendered.len() - 1);
    let verse = nearest_verse(&rendered, target, line_delta >= 0).unwrap_or(from_verse);
    let row = if rendered[target].verse == verse {
        target - line_index_for_verse(&rendered, verse)
    } else {
        0
    };
    (verse, row)
}

/// The nearest verse-bearing line to `idx`, scanning the travel direction
/// (`down`) first and the opposite direction as a fallback — so a target that
/// lands on a heading/blank row resolves to a real verse without overshooting
/// the screenful the wrong way.
fn nearest_verse(rendered: &[RenderedLine], idx: usize, down: bool) -> Option<i64> {
    let travel = if down {
        rendered[idx..].iter().find_map(real_verse)
    } else {
        rendered[..=idx].iter().rev().find_map(real_verse)
    };
    let fallback = || {
        if down {
            rendered[..idx].iter().rev().find_map(real_verse)
        } else {
            rendered[idx + 1..].iter().find_map(real_verse)
        }
    };
    travel.or_else(fallback)
}

/// The verse a rendered line belongs to, or `None` for heading/blank rows.
fn real_verse(rl: &RenderedLine) -> Option<i64> {
    (rl.verse > 0).then_some(rl.verse)
}

fn is_blank(rl: &RenderedLine) -> bool {
    rl.line
        .spans
        .iter()
        .all(|s| s.content.chars().all(|c| c == ' '))
}

fn rl_blank() -> RenderedLine {
    RenderedLine {
        line: Line::from(Span::styled(
            String::new(),
            Style::new().fg(theme::light_grey()).bg(theme::blue()),
        )),
        verse: 0,
    }
}

/// Pad every line to the given width with the pane background so the blue
/// fill is flush right (no terminal default bg bleeding through gaps after
/// short wrapped lines).
pub fn pad_to_width(lines: &[RenderedLine], width: u16) -> Vec<Line<'static>> {
    // Padding is space-only, so fg has no visual effect; bg alone communicates
    // the intent ("fill the trailing gap with the pane background").
    let pad_style = Style::new().bg(theme::blue());
    lines
        .iter()
        .map(|rl| {
            let used: usize = rl
                .line
                .spans
                .iter()
                .map(|s| display_width(&s.content))
                .sum();
            let mut spans = rl.line.spans.clone();
            let used_u16 = u16::try_from(used).unwrap_or(u16::MAX);
            if used_u16 < width {
                let pad = (width as usize).saturating_sub(used);
                spans.push(Span::styled(" ".repeat(pad), pad_style));
            }
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use crate::db::{Footnote, Heading, Passage, Verse, Xref};
    use std::collections::BTreeSet;

    const CURSOR_GLYPH: &str = "\u{25B8}";
    const BOOKMARK_GLYPH: &str = "\u{2605}";

    fn passage_with(verses: Vec<Verse>, headings: Vec<Heading>) -> Passage {
        Passage {
            translation: "en-kjv".into(),
            book_code: "GEN".into(),
            book_name: "Genesis".into(),
            book_abbrev: "Gen".into(),
            chapter: 1,
            verses,
            headings,
            footnotes: Vec::<Footnote>::new(),
            xrefs: Vec::<Xref>::new(),
        }
    }

    /// A passage in a specific book/chapter — for exercising the poetry inset,
    /// which keys off `book_code` + `chapter`.
    fn passage_in(book_code: &str, chapter: i64, verses: Vec<Verse>) -> Passage {
        Passage {
            translation: "en-kjv".into(),
            book_code: book_code.into(),
            book_name: book_code.into(),
            book_abbrev: book_code.into(),
            chapter,
            verses,
            headings: Vec::<Heading>::new(),
            footnotes: Vec::<Footnote>::new(),
            xrefs: Vec::<Xref>::new(),
        }
    }

    fn v(number: i64, text: &str) -> Verse {
        Verse {
            number,
            text: text.into(),
            footnote_count: 0,
            xref_note_count: 0,
        }
    }

    /// Return the first rendered line that belongs to `verse`.
    fn line_for_verse(lines: &[RenderedLine], verse: i64) -> &RenderedLine {
        lines
            .iter()
            .find(|rl| rl.verse == verse)
            .unwrap_or_else(|| panic!("no rendered line for verse {verse}"))
    }

    /// A bare rendered line tagged with `verse` (0 == heading/blank).
    fn rl(verse: i64) -> RenderedLine {
        RenderedLine {
            line: Line::from(""),
            verse,
        }
    }

    #[test]
    fn scroll_offset_keeps_cursor_a_third_down_and_clamps() {
        // Mid-chapter: cursor a third of the viewport down from the top.
        assert_eq!(scroll_offset(100, 50, 30), 40);
        // Near the top: target saturates to 0 (can't scroll above line 0).
        assert_eq!(scroll_offset(10, 5, 30), 0);
        // Near the end: clamped to max_top (rendered_len - viewport).
        assert_eq!(scroll_offset(100, 95, 30), 70);
        // Degenerate inputs don't panic.
        assert_eq!(scroll_offset(0, 0, 0), 0);
    }

    #[test]
    fn verse_at_screen_row_maps_rows_and_snaps_headings() {
        // Line indices: 0 blank, 1 v1, 2 v1 (wrap), 3 v2, 4 heading, 5 v3.
        let lines = vec![rl(0), rl(1), rl(1), rl(2), rl(0), rl(3)];
        let top = 5; // pane interior starts at screen row 5; idx = row - top
        assert_eq!(verse_at_screen_row(&lines, 0, top, 5), Some(1)); // blank snaps down
        assert_eq!(verse_at_screen_row(&lines, 0, top, 6), Some(1));
        assert_eq!(verse_at_screen_row(&lines, 0, top, 7), Some(1)); // v1's wrapped tail
        assert_eq!(verse_at_screen_row(&lines, 0, top, 8), Some(2));
        assert_eq!(verse_at_screen_row(&lines, 0, top, 9), Some(3)); // heading snaps down to v3
        assert_eq!(verse_at_screen_row(&lines, 0, top, 10), Some(3));
        // Past the last rendered line, and above the interior: no verse.
        assert_eq!(verse_at_screen_row(&lines, 0, top, 11), None);
        assert_eq!(verse_at_screen_row(&lines, 0, top, 4), None);
    }

    #[test]
    fn verse_at_screen_row_accounts_for_scroll() {
        let lines = vec![rl(0), rl(1), rl(1), rl(2), rl(0), rl(3)];
        // Scrolled down 2 lines: the top visible row is index 2 (v1's tail).
        assert_eq!(verse_at_screen_row(&lines, 2, 0, 0), Some(1));
        assert_eq!(verse_at_screen_row(&lines, 2, 0, 1), Some(2));
    }

    #[test]
    fn click_round_trips_to_cursor_verse_through_the_real_renderer() {
        // The cursor line, projected to its on-screen row via the shared scroll
        // helper, must resolve back to the cursor verse — ties verse_at_screen_row,
        // scroll_offset, and line_index_for_verse to what the draw lays out.
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta"), v(3, "gamma")], vec![]);
        let rendered = render_passage(&p, 2, None, &BTreeSet::new(), None, 40);
        let viewport = 10;
        let cursor_line = line_index_for_verse(&rendered, 2);
        let scroll = scroll_offset(rendered.len(), cursor_line, viewport);
        let screen_row = u16::try_from(cursor_line - scroll).unwrap();
        assert_eq!(
            verse_at_screen_row(&rendered, scroll, 0, screen_row),
            Some(2)
        );
    }

    #[test]
    fn empty_verse_renders_omitted_placeholder() {
        // An intentionally-empty verse (critical-text omission, e.g. BSB
        // Matt 17:21) must not leave a bare verse number — it shows the
        // "(omitted)" stand-in instead (issue #66, finding #3).
        let p = passage_with(vec![v(1, "In the beginning"), v(2, "")], vec![]);
        let lines = render_passage(&p, 1, None, &BTreeSet::new(), None, 40);
        let line = line_for_verse(&lines, 2);
        assert!(
            line_text(line).contains(OMITTED_PLACEHOLDER),
            "empty verse should show the placeholder: {:?}",
            line_text(line)
        );
    }

    /// Concatenate every span's content into the raw printable text for a line.
    fn line_text(rl: &RenderedLine) -> String {
        rl.line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    /// The gutter glyph span sits just after the `PANEL_PAD` left inset.
    fn gutter_glyph(rl: &RenderedLine) -> &str {
        rl.line.spans[PANEL_PAD].content.as_ref()
    }

    /// Cells before the verse body begins on `verse`'s first line — the summed
    /// width of every span up to (not including) the body span, which carries
    /// `body` verbatim. Measures the left inset (prose vs poetry).
    fn body_start_col(lines: &[RenderedLine], verse: i64, body: &str) -> usize {
        let rl = line_for_verse(lines, verse);
        let mut col = 0;
        for span in &rl.line.spans {
            if span.content == body {
                return col;
            }
            col += span.content.chars().count();
        }
        panic!("body span {body:?} not found on verse {verse}");
    }

    /// A one-verse word-diff map for `verse`, lighting the given word keys.
    fn diff_map(verse: i64, keys: &[&str]) -> crate::worddiff::PaneDiff {
        let mut m = crate::worddiff::PaneDiff::new();
        m.insert(verse, keys.iter().map(|k| (*k).to_string()).collect());
        m
    }

    /// True if any span across `verse`'s lines carries exactly `text` in the
    /// diff-emphasis style (the `diff_word` fg, bold).
    fn verse_has_diff_span(lines: &[RenderedLine], verse: i64, text: &str) -> bool {
        lines
            .iter()
            .filter(|rl| rl.verse == verse)
            .flat_map(|rl| &rl.line.spans)
            .any(|s| {
                s.content == text
                    && s.style.fg == Some(theme::diff_word())
                    && s.style.add_modifier.contains(Modifier::BOLD)
            })
    }

    #[test]
    fn word_diff_lights_only_the_divergent_word() {
        let bookmarked = BTreeSet::new();
        let diff = diff_map(1, &["beta"]);
        let lines = render_passage_with_diff(
            &passage_with(vec![v(1, "alpha beta gamma")], vec![]),
            99, // cursor elsewhere → idle row
            None,
            &bookmarked,
            None,
            80,
            Some(&diff),
        );
        assert!(
            verse_has_diff_span(&lines, 1, "beta"),
            "the divergent word must be lit in the diff style",
        );
        assert!(
            !verse_has_diff_span(&lines, 1, "alpha"),
            "an agreeing word must not be lit",
        );
        assert!(
            !verse_has_diff_span(&lines, 1, "gamma"),
            "an agreeing word must not be lit",
        );
        // The full verse text is still intact across the (now-split) spans.
        assert!(line_text(line_for_verse(&lines, 1)).contains("alpha beta gamma"));
    }

    #[test]
    fn word_diff_follows_a_word_onto_a_wrapped_line() {
        // A narrow wrap pushes the last word onto a continuation line; the
        // highlight must follow it there (chunks are tokenized independently).
        let bookmarked = BTreeSet::new();
        let diff = diff_map(1, &["foxtrot"]);
        let lines = render_passage_with_diff(
            &passage_with(vec![v(1, "alpha bravo charlie delta echo foxtrot")], vec![]),
            99,
            None,
            &bookmarked,
            None,
            40, // forces a wrap before the last word
            Some(&diff),
        );
        let verse_lines = lines.iter().filter(|rl| rl.verse == 1).count();
        assert!(verse_lines >= 2, "test needs the verse to wrap");
        assert!(
            verse_has_diff_span(&lines, 1, "foxtrot"),
            "a divergent word on a wrapped continuation line must still be lit",
        );
    }

    #[test]
    fn word_diff_is_suppressed_on_a_selected_row() {
        // The brightest-cyan selection slab owns its row; the diff overlay
        // stands down there (cyan-on-cyan would be illegible anyway).
        let bookmarked = BTreeSet::new();
        let diff = diff_map(1, &["beta"]);
        let lines = render_passage_with_diff(
            &passage_with(vec![v(1, "alpha beta gamma")], vec![]),
            1,
            Some((1, 1)), // verse 1 is the selection
            &bookmarked,
            None,
            80,
            Some(&diff),
        );
        assert!(
            !verse_has_diff_span(&lines, 1, "beta"),
            "no diff emphasis on a selected row",
        );
    }

    #[test]
    fn poetry_passage_indents_verse_body_past_prose() {
        // Same verse text in a prose book (GEN) vs a poetic book (PSA): the
        // poetic body sits exactly POETRY_INDENT cells further right.
        let bookmarked = BTreeSet::new();
        let prose = render_passage(
            &passage_in("GEN", 1, vec![v(1, "alpha")]),
            99,
            None,
            &bookmarked,
            None,
            80,
        );
        let poetry = render_passage(
            &passage_in("PSA", 1, vec![v(1, "alpha")]),
            99,
            None,
            &bookmarked,
            None,
            80,
        );
        let prose_col = body_start_col(&prose, 1, "alpha");
        let poetry_col = body_start_col(&poetry, 1, "alpha");
        assert_eq!(
            prose_col,
            PANEL_PAD + VERSE_PREFIX,
            "prose body must keep the standard prefix (regression guard)",
        );
        assert_eq!(
            poetry_col,
            prose_col + POETRY_INDENT,
            "poetry body should sit POETRY_INDENT cells right of prose",
        );
    }

    #[test]
    fn poetry_chapter_boundary_follows_the_classifier() {
        // Job's prose frame (ch 2) renders flush; its poetic dialogue (ch 3)
        // indents — exercising the chapter-granular branch of is_poetic.
        let bookmarked = BTreeSet::new();
        let prose = render_passage(
            &passage_in("JOB", 2, vec![v(1, "alpha")]),
            99,
            None,
            &bookmarked,
            None,
            80,
        );
        let poetry = render_passage(
            &passage_in("JOB", 3, vec![v(1, "alpha")]),
            99,
            None,
            &bookmarked,
            None,
            80,
        );
        assert_eq!(body_start_col(&prose, 1, "alpha"), PANEL_PAD + VERSE_PREFIX);
        assert_eq!(
            body_start_col(&poetry, 1, "alpha"),
            PANEL_PAD + VERSE_PREFIX + POETRY_INDENT,
        );
    }

    #[test]
    fn poetry_wrapped_lines_hang_indent_includes_inset() {
        // Wrapped continuation lines of a poetic verse hang-indent at the
        // prose prefix PLUS the poetry inset, so the body stays aligned.
        let long = "the quick brown fox jumps over the lazy dog and then \
                    keeps jumping for several more clauses just to ensure \
                    we cross the wrap boundary at the chosen width";
        let bookmarked = BTreeSet::new();
        let lines = render_passage(
            &passage_in("PSA", 1, vec![v(1, long)]),
            99,
            None,
            &bookmarked,
            None,
            40,
        );
        let v1_lines: Vec<&RenderedLine> = lines.iter().filter(|rl| rl.verse == 1).collect();
        assert!(v1_lines.len() >= 2, "verse must wrap to multiple lines");
        for cont in &v1_lines[1..] {
            let prefix = cont.line.spans[0].content.as_ref();
            assert_eq!(
                prefix.chars().count(),
                PANEL_PAD + VERSE_PREFIX + POETRY_INDENT,
                "poetry continuation indent must include the inset, got {prefix:?}",
            );
            assert!(
                prefix.chars().all(|c| c == ' '),
                "continuation indent should be all spaces",
            );
        }
    }

    #[test]
    fn poetry_cursor_row_still_fills_wrap_width() {
        // The full-row highlight must still span the pane on a poetic cursor
        // row — the inset spans count toward the fill, not against it.
        let bookmarked = BTreeSet::new();
        let lines = render_passage(
            &passage_in("PSA", 23, vec![v(1, "alpha"), v(2, "beta")]),
            2,
            None,
            &bookmarked,
            None,
            40,
        );
        let used: usize = line_for_verse(&lines, 2)
            .line
            .spans
            .iter()
            .map(|s| s.content.chars().count())
            .sum();
        assert_eq!(
            used, 40,
            "poetry cursor row must pad to the full wrap width"
        );
    }

    #[test]
    fn cursor_verse_renders_gutter_arrow() {
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta")], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 2, None, &bookmarked, None, 80);
        let cursor_line = line_for_verse(&lines, 2);
        assert_eq!(
            gutter_glyph(cursor_line),
            CURSOR_GLYPH,
            "cursor row's gutter should be the ▸ glyph; got {:?}",
            line_text(cursor_line),
        );
        // Non-cursor row's gutter is a single space, not any of the marker glyphs.
        let other = line_for_verse(&lines, 1);
        let g = gutter_glyph(other);
        assert_eq!(g, " ", "non-cursor gutter should be blank, got {g:?}");
    }

    #[test]
    fn bookmarked_verse_shows_star_when_not_cursor() {
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta"), v(3, "gamma")], vec![]);
        let mut bookmarked = BTreeSet::new();
        bookmarked.insert(2);
        let lines = render_passage(&p, 1, None, &bookmarked, None, 80);
        let starred = line_for_verse(&lines, 2);
        assert_eq!(
            gutter_glyph(starred),
            BOOKMARK_GLYPH,
            "bookmarked non-cursor row should display ★",
        );
        // When the cursor sits on the bookmarked verse, the cursor glyph wins.
        let lines = render_passage(&p, 2, None, &bookmarked, None, 80);
        assert_eq!(
            gutter_glyph(line_for_verse(&lines, 2)),
            CURSOR_GLYPH,
            "cursor glyph must outrank the bookmark glyph on the same row",
        );
    }

    #[test]
    fn selection_marks_anchor_and_cursor_distinctly() {
        // Multi-verse selection 2..4 with the cursor (head) at 4: verse 4 keeps
        // ▸, the anchor end (2) gets a subtle ┃ tick, and the interior (3) stays
        // blank — the bright_cyan fill marks the extent, so a tick there would
        // be clutter.
        let p = passage_with(
            vec![v(1, "alpha"), v(2, "beta"), v(3, "gamma"), v(4, "delta")],
            vec![],
        );
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 4, Some((2, 4)), &bookmarked, None, 80);
        assert_eq!(
            gutter_glyph(line_for_verse(&lines, 2)),
            "\u{2503}",
            "anchor end carries the ┃ tick",
        );
        assert_eq!(
            gutter_glyph(line_for_verse(&lines, 3)),
            " ",
            "interior blank"
        );
        assert_eq!(
            gutter_glyph(line_for_verse(&lines, 4)),
            CURSOR_GLYPH,
            "cursor head"
        );
    }

    #[test]
    fn cursor_row_has_full_width_teal_fill() {
        // Cursor verse renders as a continuous teal bar: pad, gutter, body and
        // trailing pad all share the teal bg. The verse NUMBER is the one
        // intentional exception — an inverse-video yellow chip. Other verses
        // keep the pane's blue bg.
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta")], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 2, None, &bookmarked, None, 40);

        let cursor_line = line_for_verse(&lines, 2);
        for (i, span) in cursor_line.line.spans.iter().enumerate() {
            let bg = span.style.bg;
            assert!(
                bg == Some(theme::cursor_row_bg()) || bg == Some(theme::yellow()),
                "cursor row span #{i} ({:?}) bg {bg:?} should be the teal row fill \
                 or the yellow number chip",
                span.content,
            );
        }
        // The row fill must extend to the full wrap width — otherwise the
        // highlight ends raggedly mid-line.
        let row_width: usize = cursor_line
            .line
            .spans
            .iter()
            .map(|s| s.content.chars().count())
            .sum();
        assert_eq!(
            row_width, 40,
            "cursor row should pad to the full wrap width (40), got {row_width}",
        );

        // Idle verse keeps the standard pane bg on every span.
        let idle_line = line_for_verse(&lines, 1);
        for span in &idle_line.line.spans {
            assert_eq!(
                span.style.bg,
                Some(theme::blue()),
                "non-cursor row spans must stay on blue bg",
            );
        }
    }

    #[test]
    fn peer_verse_gets_dim_teal_fill_distinct_from_cursor() {
        // The cross-pane cue: an unfocused pane faintly tints the verse whose
        // number matches the focused pane's cursor. The fill is the dim
        // peer_row_bg (input_teal) — a *different* teal from this pane's own
        // cursor row — and the verse number stays yellow (its scanning rhythm
        // survives) rather than flipping to the cursor's inverse-video chip.
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta"), v(3, "gamma")], vec![]);
        let bookmarked = BTreeSet::new();
        // Cursor on verse 1 (this pane), peer cue on verse 3 (the other pane).
        let lines = render_passage(&p, 1, None, &bookmarked, Some(3), 40);

        let peer_line = line_for_verse(&lines, 3);
        // Every span on the peer row carries the dim peer fill (the number is
        // yellow-on-peer-fill, not a separate chip bg).
        for span in &peer_line.line.spans {
            assert_eq!(
                span.style.bg,
                Some(theme::peer_row_bg()),
                "peer row span {:?} must use the dim peer teal fill",
                span.content,
            );
        }
        // The peer fill must NOT be the local cursor's teal — that would read
        // as a second cursor in the same pane.
        assert_ne!(
            theme::peer_row_bg(),
            theme::cursor_row_bg(),
            "peer cue must be a distinct teal from the cursor row",
        );
        // The peer row carries no ▸ cursor arrow (it's passive, read-only).
        assert_eq!(
            gutter_glyph(peer_line),
            " ",
            "peer row must not draw a cursor arrow",
        );
        // The peer row pads to the full wrap width like other highlighted rows.
        let used: usize = peer_line
            .line
            .spans
            .iter()
            .map(|s| s.content.chars().count())
            .sum();
        assert_eq!(used, 40, "peer row must fill the wrap width");
    }

    #[test]
    fn peer_verse_missing_in_pane_highlights_nothing() {
        // If the focused pane's cursor verse doesn't exist in this pane (the
        // common case — versification differs), nothing is highlighted: every
        // row stays idle, no error.
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta")], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 1, None, &bookmarked, Some(99), 40);
        for verse in [2] {
            let row = line_for_verse(&lines, verse);
            for span in &row.line.spans {
                assert_eq!(
                    span.style.bg,
                    Some(theme::blue()),
                    "no verse should carry the peer fill when the peer verse is absent",
                );
            }
        }
    }

    #[test]
    fn local_cursor_outranks_peer_cue_on_same_verse() {
        // Where a pane's own cursor and the peer cue land on the same verse
        // number, the local cursor wins — the pane's own state is never masked
        // by the passive cross-pane hint.
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta")], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 2, None, &bookmarked, Some(2), 40);
        let row = line_for_verse(&lines, 2);
        assert_eq!(
            gutter_glyph(row),
            CURSOR_GLYPH,
            "local cursor keeps its ▸ even when the peer cue coincides",
        );
        assert!(
            row.line
                .spans
                .iter()
                .any(|s| s.style.bg == Some(theme::cursor_row_bg())),
            "the row must read as the local cursor (teal), not the dim peer fill",
        );
    }

    #[test]
    fn selection_rows_use_bright_cyan_row_fill() {
        // Every verse in a visual selection — including the cursor end — gets
        // the brightest-cyan slab; the cursor is set apart only by its ▸ glyph
        // (see selection_gutter_is_blank_while_cursor_keeps_arrow), not a
        // different fill. Idle rows stay on the blue pane.
        let p = passage_with(
            vec![v(1, "alpha"), v(2, "beta"), v(3, "gamma"), v(4, "delta")],
            vec![],
        );
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 4, Some((2, 4)), &bookmarked, None, 40);

        let row_bg = |verse: i64| {
            line_for_verse(&lines, verse).line.spans[0]
                .style
                .bg
                .expect("span must have a bg")
        };
        assert_eq!(row_bg(2), theme::selection_bg(), "selected non-cursor");
        assert_eq!(row_bg(3), theme::selection_bg(), "selected non-cursor");
        assert_eq!(
            row_bg(4),
            theme::selection_bg(),
            "cursor verse is part of the bright-cyan range",
        );
        assert_eq!(row_bg(1), theme::blue(), "idle row stays on pane bg");

        // Selection rows pad to full wrap width, same as the cursor row.
        let used: usize = line_for_verse(&lines, 2)
            .line
            .spans
            .iter()
            .map(|s| s.content.chars().count())
            .sum();
        assert_eq!(used, 40, "selection row must fill the wrap width");
    }

    #[test]
    fn heading_anchored_before_verse_appears_in_flow() {
        let p = passage_with(
            vec![v(1, "alpha"), v(2, "beta")],
            vec![Heading {
                before_verse: 2,
                style: "s1".into(),
                text: "Section heading".into(),
            }],
        );
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 1, None, &bookmarked, None, 80);
        let heading_idx = lines
            .iter()
            .position(|rl| line_text(rl).contains("Section heading"))
            .expect("heading text should appear in rendered output");
        // Heading lands above the verse it anchors before.
        let v2_idx = lines.iter().position(|rl| rl.verse == 2).expect("verse 2");
        assert!(
            heading_idx < v2_idx,
            "heading should appear before its anchor verse (heading={heading_idx}, v2={v2_idx})",
        );
    }

    #[test]
    fn parallel_heading_style_is_suppressed_from_reading_flow() {
        // `r`-style headings go to the sidebar, not the body. The reading
        // flow must not include them.
        let p = passage_with(
            vec![v(1, "alpha")],
            vec![Heading {
                before_verse: 1,
                style: "r".into(),
                text: "Parallel: Mark 1:1".into(),
            }],
        );
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 1, None, &bookmarked, None, 80);
        for rl in &lines {
            assert!(
                !line_text(rl).contains("Parallel: Mark 1:1"),
                "r-style heading leaked into reading flow",
            );
        }
    }

    #[test]
    fn wrapped_lines_hang_indent_under_the_verse_number() {
        // Long verse text should wrap; subsequent lines share the same
        // `verse` id but start with VERSE_PREFIX worth of spaces, not the
        // verse-number column.
        let long = "the quick brown fox jumps over the lazy dog and then \
                    keeps jumping for several more clauses just to ensure \
                    we cross the wrap boundary at the chosen width";
        let p = passage_with(vec![v(1, long)], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 1, None, &bookmarked, None, 40);
        let v1_lines: Vec<&RenderedLine> = lines.iter().filter(|rl| rl.verse == 1).collect();
        assert!(
            v1_lines.len() >= 2,
            "expected the verse to wrap into multiple lines",
        );
        // Subsequent (wrapped) lines have a single prefix span of pure
        // spaces, exactly VERSE_PREFIX wide.
        for cont in &v1_lines[1..] {
            let prefix = cont.line.spans[0].content.as_ref();
            assert_eq!(
                prefix.chars().count(),
                PANEL_PAD + VERSE_PREFIX,
                "wrapped line's first span should be PANEL_PAD+VERSE_PREFIX spaces, got {prefix:?}",
            );
            assert!(
                prefix.chars().all(|c| c == ' '),
                "wrapped indent prefix should be all spaces",
            );
        }
    }

    #[test]
    fn pressing_v_with_no_movement_highlights_one_verse() {
        // Visual mode with anchor == cursor (`v` then no motion) yields
        // selection == Some((c, c)). That single verse must read as the
        // brightest-cyan selection (immediate confirmation) AND keep its ▸
        // glyph — not as the calmer normal-mode teal cursor.
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta"), v(3, "gamma")], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 2, Some((2, 2)), &bookmarked, None, 40);
        let row = line_for_verse(&lines, 2);
        assert_eq!(gutter_glyph(row), CURSOR_GLYPH, "cursor keeps its arrow");
        assert!(
            row.line
                .spans
                .iter()
                .any(|s| s.style.bg == Some(theme::selection_bg())),
            "the single visual verse must use the brightest-cyan selection fill",
        );
        assert!(
            row.line
                .spans
                .iter()
                .all(|s| s.style.bg != Some(theme::cursor_row_bg())),
            "it must not read as the normal-mode teal cursor",
        );
    }

    #[test]
    fn cursor_verse_number_is_inverse_video() {
        // The cursor verse's number is the one inverse-video chip: teal text
        // on a yellow bg, so the position pops while other numbers keep the
        // yellow-on-blue scanning rhythm.
        let p = passage_with(vec![v(1, "alpha"), v(2, "beta")], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 2, None, &bookmarked, None, 40);
        let row = line_for_verse(&lines, 2);
        let num = row
            .line
            .spans
            .iter()
            .find(|s| {
                let t = s.content.trim();
                !t.is_empty() && t.chars().all(|c| c.is_ascii_digit())
            })
            .expect("verse-number span");
        assert_eq!(num.style.bg, Some(theme::yellow()));
        assert_eq!(num.style.fg, Some(theme::cursor_row_bg()));
    }

    #[test]
    fn three_digit_verse_number_keeps_body_aligned() {
        // The number field is exactly VERSE_NUM_WIDTH cells for both 1- and
        // 3-digit numbers, followed by a fixed 2-space gutter gap, so
        // Psalm-119-style verses don't shift the body. Span layout:
        // [PANEL_PAD pad][gutter][number][2-space gap][body…].
        let p = passage_with(vec![v(9, "alpha"), v(119, "beta")], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 1, None, &bookmarked, None, 40);
        for verse in [9, 119] {
            let spans = &line_for_verse(&lines, verse).line.spans;
            assert_eq!(
                spans[PANEL_PAD + 1].content.chars().count(),
                VERSE_NUM_WIDTH,
                "verse {verse} number field must be a fixed {VERSE_NUM_WIDTH} cells",
            );
            assert_eq!(
                spans[PANEL_PAD + 2].content,
                "  ",
                "verse {verse} number is followed by a fixed 2-space gutter gap",
            );
        }
    }

    #[test]
    fn footnote_and_xref_markers_use_cp437_glyphs() {
        // Footnotes render `*`, cross-refs `+`, both dim (light_grey) and
        // non-bold so they read as secondary metadata, not prose.
        let mut verse = v(1, "alpha");
        verse.footnote_count = 1;
        verse.xref_note_count = 1;
        let p = passage_with(vec![verse], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 5, None, &bookmarked, None, 80);
        let row = line_for_verse(&lines, 1);
        let text = line_text(row);
        assert!(text.contains('*'), "footnote marker * missing: {text:?}");
        assert!(text.contains('+'), "xref marker + missing: {text:?}");
        let marker = row
            .line
            .spans
            .iter()
            .find(|s| s.content.contains('*') || s.content.contains('+'))
            .expect("marker span");
        assert_eq!(
            marker.style.fg,
            Some(theme::light_grey()),
            "markers are dim"
        );
        assert!(
            !marker
                .style
                .add_modifier
                .contains(ratatui::style::Modifier::BOLD),
            "markers must not be bold",
        );
    }

    #[test]
    fn body_text_caps_at_max_width_on_wide_panes() {
        // On a very wide pane the verse body must still wrap at the readable
        // cap (MAX_BODY_WIDTH), not stretch to the full width. Without the cap
        // this ~180-char verse would fit on a single line at wrap_width 200.
        let long = "the quick brown fox jumps over the lazy dog and then keeps \
                    jumping through several more clauses written purely to ensure \
                    we comfortably clear the seventy-column boundary on a wide pane";
        let p = passage_with(vec![v(1, long)], vec![]);
        let bookmarked = BTreeSet::new();
        let lines = render_passage(&p, 1, None, &bookmarked, None, 200);
        let body_lines = lines.iter().filter(|rl| rl.verse == 1).count();
        assert!(
            body_lines >= 2,
            "wide pane must still wrap the body at the cap, got {body_lines} line(s)",
        );
    }

    #[test]
    fn paging_moves_by_lines_when_verses_are_single_line() {
        // Wide wrap → every verse is one row, so the layout is
        // [blank, v1, v2, … v10] and a `line_delta` maps 1:1 onto verses.
        let verses: Vec<Verse> = (1..=10).map(|n| v(n, "short")).collect();
        let p = passage_with(verses, vec![]);
        assert_eq!(
            verse_after_paging(&p, 1, 0, 80, 4).0,
            5,
            "down 4 lines from v1 lands on v5",
        );
        assert_eq!(
            verse_after_paging(&p, 5, 0, 80, -3).0,
            2,
            "up 3 lines from v5 lands on v2",
        );
    }

    #[test]
    fn paging_accounts_for_wrapped_verse_height() {
        // A verse that wraps to several rows counts for its full height: paging
        // a couple of lines down from v1 stays *inside* v2, it doesn't skip it.
        let long = "the quick brown fox jumps over the lazy dog and keeps on \
                    going well past the wrap boundary so this verse occupies \
                    several rows on a narrow pane";
        let p = passage_with(vec![v(1, "a"), v(2, long), v(3, "c")], vec![]);
        let wrap = 40;
        let rendered = render_passage(&p, 1, None, &BTreeSet::new(), None, wrap);
        assert!(
            rendered.iter().filter(|rl| rl.verse == 2).count() >= 2,
            "precondition: v2 must wrap to multiple rows",
        );
        assert_eq!(
            verse_after_paging(&p, 1, 0, wrap, 2).0,
            2,
            "2 lines down from v1 lands inside the wrapped v2, not on v3",
        );
    }

    #[test]
    fn paging_clamps_at_chapter_ends() {
        let verses: Vec<Verse> = (1..=5).map(|n| v(n, "short")).collect();
        let p = passage_with(verses, vec![]);
        assert_eq!(
            verse_after_paging(&p, 5, 0, 80, 999).0,
            5,
            "paging past the end clamps to the last verse",
        );
        assert_eq!(
            verse_after_paging(&p, 1, 0, 80, -999).0,
            1,
            "paging past the top clamps to the first verse",
        );
    }

    #[test]
    fn paging_onto_a_heading_resolves_to_a_real_verse() {
        // The heading inserts blank/heading/blank rows before v3. A page that
        // lands in that block must resolve to a real verse, never 0.
        let p = passage_with(
            vec![v(1, "a"), v(2, "b"), v(3, "c")],
            vec![Heading {
                before_verse: 3,
                style: "s1".into(),
                text: "Section".into(),
            }],
        );
        for delta in 1..=5 {
            let got = verse_after_paging(&p, 1, 0, 80, delta).0;
            assert!(got > 0, "delta {delta} resolved to a non-verse row ({got})");
        }
    }

    #[test]
    fn paging_through_a_verse_taller_than_the_viewport_keeps_its_identity() {
        let p = passage_with(vec![v(1, &"天地".repeat(26)), v(2, "末")], vec![]);
        let rendered = render_passage(&p, 1, None, &BTreeSet::new(), None, 12);
        let first = line_index_for_verse(&rendered, 1);
        let mut covered = std::collections::BTreeSet::new();
        let mut cursor = (1, 0);
        let height = 4;
        loop {
            let top = passage_scroll(&rendered, cursor.0, cursor.1, height);
            covered.extend(top..(top + height).min(rendered.len()));
            assert_eq!(verse_at_screen_row(&rendered, top, 0, 2), Some(1));
            let next = verse_after_paging(&p, cursor.0, cursor.1, 12, height as i64);
            assert_ne!(next, cursor);
            if next.0 != 1 {
                break;
            }
            cursor = next;
        }
        let end = line_index_for_verse(&rendered, 2);
        assert!((first..end).all(|row| covered.contains(&row)));
        assert!(verse_after_paging(&p, 2, 0, 12, -(height as i64)).1 > 0);
    }

    #[test]
    fn mixed_script_verse_renders_every_body_segment_and_keeps_markers() {
        let text = "  天地  Cafe\u{301} \t「你好。」　abcdefghijk";
        let mut verse = v(11, text);
        verse.footnote_count = 1;
        verse.xref_note_count = 1;
        let p = passage_with(vec![verse], vec![]);
        for width in [5, 10, 19, 32, 70, 140] {
            let rows = render_passage(&p, 0, None, &BTreeSet::new(), None, width);
            let mut rows = rows.iter().filter(|row| row.verse == 11);
            let first = rows.next().unwrap();
            let stacked = usize::from(width) < PANEL_PAD + VERSE_PREFIX + 2;
            let first_body = if stacked { 2 } else { 4 };
            let mut body = String::new();
            let mut markers = String::new();
            for span in first
                .line
                .spans
                .iter()
                .skip(first_body)
                .chain(rows.flat_map(|row| row.line.spans.iter().skip(1)))
            {
                if span.content.trim() == "*+" {
                    markers.push_str(span.content.trim());
                } else {
                    body.push_str(&span.content);
                }
            }
            assert_eq!(body, text.replace('\t', " "));
            assert_eq!(markers, "*+");
        }
    }

    #[test]
    fn paging_zero_lines_stays_put() {
        let p = passage_with(vec![v(1, "a"), v(2, "b"), v(3, "c")], vec![]);
        assert_eq!(verse_after_paging(&p, 2, 0, 80, 0).0, 2);
    }
}
