//! Top-level frame layout: menu bar / body / status bar.

#![allow(
    clippy::redundant_pub_crate,
    reason = "pub(crate) documents crate-internal intent in a binary crate \
              with an empty lib.rs; the lint's suggestion to use bare `pub` \
              is the wrong direction for our convention"
)]

pub mod bookmarks;
pub mod desktop;
pub mod dialog;
pub mod find;
pub mod footnote;
pub mod goto;
pub mod help;
pub mod listnav;
pub mod menubar;
pub mod passage;
pub mod sidebar;
pub mod splash;
pub mod statusbar;
pub mod translations;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders, Widget};

use crate::db::Passage;

/// One reading column's render inputs. The reading view holds a slice of
/// these — one per compare pane.
pub struct PaneRender<'a> {
    pub passage: &'a Passage,
    pub cursor_verse: i64,
    pub continuation: usize,
    pub selection: Option<(i64, i64)>,
    pub bookmarked: &'a std::collections::BTreeSet<i64>,
    /// The focused pane draws a filled `bright_cyan` title bar + double-line
    /// border + mode pill; others dim to a single-line border. (The loud
    /// focus chrome only applies when there's more than one pane — see
    /// [`passage::PassageView::compare_mode`].)
    pub is_focused: bool,
    /// Set only when the pane was opened from the `K` xref popup via `s`: the
    /// source reference (`"John 3:16"`), rendered as `… ← John 3:16` in the
    /// title. `None` for `Ctrl-W v` compares and the single-pane view.
    pub origin_label: Option<&'a str>,
    /// The focused pane's cursor verse, threaded into each *unfocused* pane so
    /// it can faintly tint the matching verse (a passive cross-pane locator).
    /// `None` on the focused pane and the single-pane view.
    pub peer_verse: Option<i64>,
    /// This pane's cross-pane word diff (verse → diverging word keys), or
    /// `None` when the toggle is off or there's nothing to compare against.
    pub word_diff: Option<&'a crate::worddiff::PaneDiff>,
}

pub struct Frame<'a> {
    pub menu_title: &'a str,
    pub status: &'a [statusbar::Shortcut<'a>],
    pub status_mode: &'a str,
    /// Paint the status pill as a warning (red) instead of the neutral mode
    /// pill — set when `status_mode` is a warning hint such as "Too narrow".
    pub status_warn: bool,
    /// One per compare pane, left-to-right. Always at least one.
    pub panes: &'a [PaneRender<'a>],
    pub show_sidebar: bool,
    /// Maximum width (cols) of the reading pane in single-pane mode.
    /// Centered if the terminal is wider; compare panes split the body
    /// evenly instead.
    pub max_reading_width: u16,
}

impl Frame<'_> {
    pub fn render(&self, area: Rect, buf: &mut Buffer) {
        let (menu_area, body_area, status_area) = split(area);
        menubar::render(self.menu_title, menu_area, buf);
        desktop::render(body_area, buf);
        let (rects, sidebar_rect) = panes_layout(
            body_area,
            self.panes.len(),
            self.max_reading_width,
            self.show_sidebar,
        );
        // In a multi-pane split, only the rightmost pane keeps its drop
        // shadow (it falls on the blue desktop); interior panes suppress it so
        // adjacent columns tile flush instead of smudging a shadow onto the
        // next pane's border. A single pane always keeps its shadow.
        let compare_mode = self.panes.len() > 1;
        let last = self.panes.len().saturating_sub(1);
        for (i, (rect, pane)) in rects.iter().zip(self.panes).enumerate() {
            passage::PassageView {
                passage: pane.passage,
                cursor_verse: pane.cursor_verse,
                continuation: pane.continuation,
                selection: pane.selection,
                bookmarked: pane.bookmarked,
                is_focused: pane.is_focused,
                compare_mode,
                origin_label: pane.origin_label,
                peer_verse: pane.peer_verse,
                suppress_shadow: compare_mode && i != last,
                word_diff: pane.word_diff,
            }
            .render(*rect, buf);
        }
        // The sidebar appears only in single-pane mode (panes_layout yields
        // `Some` only when n == 1), so it follows the sole pane.
        if let Some(sb) = sidebar_rect
            && let Some(pane) = self.panes.first()
        {
            sidebar::SidebarView {
                passage: pane.passage,
                cursor_verse: pane.cursor_verse,
                selection: pane.selection,
            }
            .render(sb, buf);
        }
        statusbar::render(
            self.status,
            status_area,
            buf,
            self.status_mode,
            self.status_warn,
        );
    }
}

const fn split(area: Rect) -> (Rect, Rect, Rect) {
    let menu = Rect::new(area.x, area.y, area.width, 1);
    let status = Rect::new(
        area.x,
        area.y + area.height.saturating_sub(1),
        area.width,
        1,
    );
    let body = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(2),
    );
    (menu, body, status)
}

/// References-sidebar geometry: the gap between the reading pane and the
/// sidebar (1-col margin + drop shadow), the sidebar's own width, and the extra
/// slack required before the two-pane layout engages.
const SIDEBAR_GAP: u16 = 2;
const SIDEBAR_COLS: u16 = 34;
const SIDEBAR_SLACK: u16 = 4;

/// Hard cap on the effective reading-pane width, in columns. Equals the default
/// `[reading] max_width`, so the default layout is unchanged; a larger
/// `max_width` is clamped to this (issue #66, finding #20). Verse text already
/// wraps at `render::MAX_BODY_WIDTH` (~70) for readability, so widening the pane
/// past ~80 only stretched the chrome and — worse — pushed the references
/// sidebar threshold out of reach (a `max_width = 200` would have demanded a
/// ~240-col terminal before the sidebar appeared). Capping here keeps both the
/// pane and the sidebar trigger sane regardless of the configured knob.
pub(crate) const READING_WIDTH_CAP: u16 = 80;

/// Minimum terminal width to show the references sidebar beside a
/// `max_reading_w`-wide reading pane. Saturating throughout: a pathological
/// `max_reading_w` (e.g. a malformed config) saturates high rather than
/// overflowing, so the sidebar simply never fits.
#[must_use]
pub fn sidebar_min_width(max_reading_w: u16) -> u16 {
    // Cap the effective width so a large `max_width` can't push the sidebar
    // threshold out of reach (issue #66, finding #20).
    max_reading_w
        .min(READING_WIDTH_CAP)
        .saturating_add(SIDEBAR_GAP)
        .saturating_add(SIDEBAR_COLS)
        .saturating_add(SIDEBAR_SLACK)
}

/// Whether `total_width` columns can fit the references sidebar beside a
/// `max_reading_w`-wide reading pane. Single source of truth for the width
/// gate, shared by [`body_layout`] and the status-bar cue so the mode pill and
/// footer never advertise a sidebar the terminal is too narrow to show (issue
/// #66, finding #5).
#[must_use]
pub fn sidebar_fits(total_width: u16, max_reading_w: u16) -> bool {
    total_width >= sidebar_min_width(max_reading_w)
}

/// Returns (`reading_rect`, `sidebar_rect`). The sidebar is only shown if there's
/// enough horizontal room AND the caller asked for it.
fn body_layout(body: Rect, show_sidebar: bool, max_reading_w: u16) -> (Rect, Option<Rect>) {
    // Cap the effective reading width: a large `max_width` neither balloons the
    // pane nor pushes the sidebar threshold (issue #66, finding #20). At the
    // default (80) this is a no-op — min(80, 80) == 80 — so the default layout
    // is byte-identical.
    let max_reading_w = max_reading_w.min(READING_WIDTH_CAP);
    let h = body.height.saturating_sub(2);
    let y = body.y + 1;

    if !show_sidebar || !sidebar_fits(body.width, max_reading_w) {
        // Centered single pane.
        let w = body.width.min(max_reading_w).saturating_sub(2);
        let x = body.x + (body.width.saturating_sub(w)) / 2;
        return (Rect::new(x, y, w, h), None);
    }

    // Two-pane layout: reading flush-left of the centered group, sidebar to
    // its right.
    let total = max_reading_w
        .saturating_add(SIDEBAR_GAP)
        .saturating_add(SIDEBAR_COLS);
    let left = body.x + (body.width.saturating_sub(total)) / 2;
    let reading = Rect::new(left, y, max_reading_w.saturating_sub(2), h);
    let sidebar = Rect::new(
        left.saturating_add(max_reading_w)
            .saturating_add(SIDEBAR_GAP),
        y,
        SIDEBAR_COLS.saturating_sub(2),
        h,
    );
    (reading, Some(sidebar))
}

/// Minimum interior width for a compare column before the open-pane action
/// refuses to add another. A bordered pane spends ~6 cols on chrome (the
/// 1-col panel pad, the 1-col gutter, the 3-col verse number, the 2-col gutter
/// gap), so a 40-col interior leaves ~34 cols of prose — about 5–7 words a
/// line, the floor for comfortable reading. 28 (the original) frayed badly at
/// 3 panes (~44 cols apiece), wrapping every verse to 2–3 words a line; 40 is
/// the readable floor that still lets the width be the natural pane-count
/// limiter (no hard cap on panes — a wide terminal can fit several).
pub const MIN_PANE_W: u16 = 40;
/// Columns of blue desktop left between adjacent compare panes.
const PANE_GAP: u16 = 1;
/// Interior columns each pane loses to its drop-shadow inset. Named so
/// [`min_pane_interior`] and [`min_total_width`] share the one figure and
/// can't drift apart.
const PANE_SHADOW_INSET: u16 = 2;

/// The interior (text) width the *narrowest* of `n` evenly-split panes would
/// get across a body `total` cols wide — the figure the open-pane guard
/// checks against [`MIN_PANE_W`]. Mirrors [`panes_layout`]'s column math
/// exactly (the inter-column [`PANE_GAP`]s and the [`PANE_SHADOW_INSET`] each
/// pane loses), so the guard can't approve a split that the layout then
/// renders below the readable threshold.
#[must_use]
pub fn min_pane_interior(total: u16, n: usize) -> u16 {
    let n_u16 = u16::try_from(n).unwrap_or(u16::MAX).max(1);
    let gaps = PANE_GAP.saturating_mul(n_u16.saturating_sub(1));
    let each = total.saturating_sub(gaps) / n_u16;
    each.saturating_sub(PANE_SHADOW_INSET)
}

/// The minimum total terminal width that keeps each of `n` evenly-split panes
/// at or above [`MIN_PANE_W`] interior columns — the inverse of
/// [`min_pane_interior`]. Used to tell the user how wide to go when a compare
/// pane is refused ("need 85+ cols").
#[must_use]
pub fn min_total_width(n: usize) -> u16 {
    let n_u16 = u16::try_from(n).unwrap_or(u16::MAX).max(1);
    let gaps = PANE_GAP.saturating_mul(n_u16.saturating_sub(1));
    gaps.saturating_add(n_u16.saturating_mul(MIN_PANE_W + PANE_SHADOW_INSET))
}

/// Lay out `n` reading panes across `body`, returning one rect per pane
/// (left-to-right) plus an optional sidebar rect.
///
/// `n == 1` delegates to [`body_layout`], preserving the centered-pane +
/// optional-sidebar behavior (and its tests) verbatim. `n >= 2` splits the
/// body into equal columns (remainder distributed left-to-right) and
/// suppresses the sidebar — there's no room for it beside multiple panes.
///
/// TODO(design): a slim sidebar on very wide terminals (keeping notes visible
/// alongside 2 panes when the body is, say, ≥200 cols) is deferred polish, not
/// implemented here.
fn panes_layout(
    body: Rect,
    n: usize,
    max_reading_w: u16,
    show_sidebar: bool,
) -> (Vec<Rect>, Option<Rect>) {
    if n <= 1 {
        let (reading, sb) = body_layout(body, show_sidebar, max_reading_w);
        return (vec![reading], sb);
    }
    // Mirror body_layout's inner inset: 1-row top pad, height minus 2.
    let h = body.height.saturating_sub(2);
    let y = body.y + 1;
    let n_u16 = u16::try_from(n).unwrap_or(u16::MAX);
    let gaps = PANE_GAP.saturating_mul(n_u16.saturating_sub(1));
    let avail = body.width.saturating_sub(gaps);
    let each = avail / n_u16;
    let mut remainder = avail % n_u16;
    let mut rects = Vec::with_capacity(n);
    let mut x = body.x;
    for _ in 0..n {
        let mut col = each;
        if remainder > 0 {
            col += 1;
            remainder -= 1;
        }
        // Each PassageView insets by its own border; subtract the 2-col drop
        // shadow like body_layout does for the single pane.
        rects.push(Rect::new(x, y, col.saturating_sub(2), h));
        x = x.saturating_add(col).saturating_add(PANE_GAP);
    }
    (rects, None)
}

/// The interior `(wrap_width, viewport_height)` of each reading pane for the
/// given terminal `area`, pane count, and layout settings — one entry per
/// pane, left-to-right. Delegates to the same [`panes_layout`] (and so the
/// same [`body_layout`]) that [`Frame::render`] draws into, then insets each
/// rect by its border the way [`passage::PassageView`] does, so the figures
/// match what's actually on screen.
///
/// Surfaced so the run loop can size viewport-relative paging (`Ctrl-D` /
/// `Ctrl-F` / `Space`) to the visible rows instead of a fixed verse count,
/// without reaching into the draw closure for the rects.
pub(crate) fn pane_viewports(
    area: Rect,
    panes: usize,
    max_reading_width: u16,
    show_sidebar: bool,
) -> Vec<(u16, u16)> {
    pane_content_rects(area, panes, max_reading_width, show_sidebar)
        .iter()
        .map(|r| (r.width, r.height))
        .collect()
}

/// The text-interior [`Rect`] of each reading pane for the given terminal
/// `area`, pane count, and layout — one entry per pane, left-to-right, in
/// absolute screen coordinates. Shares the same [`panes_layout`] (and so
/// [`body_layout`]) that [`Frame::render`] draws into, then insets each pane
/// rect by its border exactly as [`passage::PassageView`] does, so a mouse
/// hit-test lands on the very cells the draw painted.
///
/// This is the single source the run loop's click handling and the
/// viewport-sizing [`pane_viewports`] both derive from, so the geometry the
/// mouse tests against can't drift from the geometry that was rendered.
pub(crate) fn pane_content_rects(
    area: Rect,
    panes: usize,
    max_reading_width: u16,
    show_sidebar: bool,
) -> Vec<Rect> {
    let (_menu, body, _status) = split(area);
    let (rects, _sidebar) = panes_layout(body, panes, max_reading_width, show_sidebar);
    rects
        .iter()
        // PassageView wraps each rect in a bordered Block (Borders::ALL); the
        // text interior is that block's inner rect — inset one cell per side.
        .map(|r| Block::default().borders(Borders::ALL).inner(*r))
        .collect()
}

/// The body rect — the terminal `area` minus the one-row menu strip and the
/// one-row status bar. The region the reading panes and the splash are laid
/// out within; exposed so the run loop's mouse handling can reconstruct the
/// same region the draw used (see [`Frame::render`] and the splash draw).
pub(crate) const fn body_area(area: Rect) -> Rect {
    split(area).1
}

#[cfg(test)]
mod tests {
    use super::{
        MIN_PANE_W, READING_WIDTH_CAP, body_layout, min_pane_interior, min_total_width,
        pane_content_rects, pane_viewports, panes_layout, sidebar_fits, sidebar_min_width,
    };
    use ratatui::layout::Rect;

    #[test]
    fn sidebar_fits_matches_body_layout_threshold() {
        // The width gate the mode pill / footer consult must agree exactly with
        // the layout the draw actually performs, at the boundary column.
        let need = sidebar_min_width(80);
        assert!(sidebar_fits(need, 80));
        assert!(!sidebar_fits(need - 1, 80));
        for w in [need - 1, need, need + 50] {
            let body = Rect::new(0, 0, w, 40);
            let (_reading, sidebar) = body_layout(body, true, 80);
            assert_eq!(
                sidebar.is_some(),
                sidebar_fits(w, 80),
                "sidebar_fits({w}) must predict body_layout's sidebar"
            );
        }
    }

    #[test]
    fn sidebar_min_width_caps_the_reading_width() {
        // The effective reading width is capped at READING_WIDTH_CAP (issue #66,
        // finding #20), so a large `max_width` knob can't push the sidebar
        // threshold out of reach: any value at or above the cap yields the same
        // threshold as the cap itself (= 80 + 2 + 34 + 4 = 120).
        assert_eq!(sidebar_min_width(80), 120);
        assert_eq!(sidebar_min_width(200), sidebar_min_width(80));
        assert_eq!(sidebar_min_width(u16::MAX), sidebar_min_width(80));
        // The sidebar therefore appears at the same ~120-col terminal whether
        // max_width is 80 or 200 — not 240.
        assert!(sidebar_fits(120, 200));
        assert!(!sidebar_fits(119, 200));
    }

    #[test]
    fn min_total_width_is_the_inverse_of_min_pane_interior() {
        // Known anchors: a 2nd pane needs 85 cols, a 3rd needs 128.
        assert_eq!(min_total_width(2), 85);
        assert_eq!(min_total_width(3), 128);
        // The reported width is the tight boundary: it keeps every pane at or
        // above MIN_PANE_W, and one column less drops below it.
        for n in 1..=4usize {
            let w = min_total_width(n);
            assert!(
                min_pane_interior(w, n) >= MIN_PANE_W,
                "min_total_width({n}) = {w} must keep every pane readable"
            );
            assert!(
                min_pane_interior(w - 1, n) < MIN_PANE_W,
                "min_total_width({n}) = {w} must be the tight boundary"
            );
        }
    }

    #[test]
    fn body_layout_caps_absurd_max_width() {
        // A pathological max_reading_width (e.g. a malformed config) is clamped
        // to READING_WIDTH_CAP rather than overflowing or ballooning the layout
        // (issue #66, finding #20). At a 120-col body the capped (80) pane fits
        // the sidebar, and the reading width never exceeds the cap.
        let body = Rect::new(0, 0, 120, 40);
        let (reading_capped, sidebar) = body_layout(body, true, u16::MAX);
        assert!(
            sidebar.is_some(),
            "capped width fits the sidebar at 120 cols"
        );
        assert!(reading_capped.width <= READING_WIDTH_CAP);
        // An absurd width lays out identically to the cap itself.
        let (reading_at_cap, sidebar_at_cap) = body_layout(body, true, READING_WIDTH_CAP);
        assert_eq!(reading_capped, reading_at_cap);
        assert_eq!(sidebar, sidebar_at_cap);
    }

    #[test]
    fn body_layout_two_pane_when_wide_enough() {
        let body = Rect::new(0, 0, 200, 40);
        let (_reading, sidebar) = body_layout(body, true, 80);
        assert!(
            sidebar.is_some(),
            "wide terminal + sidebar on should yield two panes"
        );
    }

    #[test]
    fn panes_layout_single_delegates_to_body_layout() {
        let body = Rect::new(0, 0, 200, 40);
        let (rects, sidebar) = panes_layout(body, 1, 80, true);
        assert_eq!(rects.len(), 1, "n==1 yields exactly one pane rect");
        assert!(sidebar.is_some(), "single pane keeps the sidebar when wide");
    }

    #[test]
    fn panes_layout_multi_splits_evenly_no_sidebar() {
        let body = Rect::new(0, 1, 240, 40);
        for n in 2..=4usize {
            let (rects, sidebar) = panes_layout(body, n, 80, true);
            assert_eq!(rects.len(), n, "one rect per pane");
            assert!(sidebar.is_none(), "compare mode suppresses the sidebar");
            // Columns are left-to-right and non-overlapping.
            for w in rects.windows(2) {
                assert!(w[0].x < w[1].x, "pane x-coords strictly increasing");
                assert!(
                    w[0].x + w[0].width <= w[1].x + 2,
                    "panes don't overlap (allowing the 2-col shadow inset)"
                );
            }
            // Widths differ by at most 1 (remainder distribution).
            let max = rects.iter().map(|r| r.width).max().unwrap();
            let min = rects.iter().map(|r| r.width).min().unwrap();
            assert!(max - min <= 1, "equal columns up to the remainder");
        }
    }

    #[test]
    fn panes_layout_narrow_does_not_panic() {
        // A terminal far too narrow for the requested panes must still return
        // rects without overflowing the layout arithmetic.
        let body = Rect::new(0, 1, 10, 20);
        let (rects, _) = panes_layout(body, 4, 80, false);
        assert_eq!(rects.len(), 4);
    }

    #[test]
    fn pane_viewports_match_the_drawn_pane_interiors() {
        // The run loop sizes paging off pane_viewports; it must equal the inner
        // (border-inset) dims of the rects panes_layout actually draws, for both
        // the centered single pane and the even multi-pane split.
        let area = Rect::new(0, 0, 200, 40);
        let (_menu, body, _status) = super::split(area);
        for n in 1..=3usize {
            let vps = pane_viewports(area, n, 80, true);
            let (rects, _) = panes_layout(body, n, 80, true);
            assert_eq!(vps.len(), rects.len(), "one viewport per pane (n={n})");
            for (vp, rect) in vps.iter().zip(&rects) {
                assert_eq!(
                    *vp,
                    (rect.width.saturating_sub(2), rect.height.saturating_sub(2)),
                    "viewport must equal the pane rect inset by its border (n={n})",
                );
            }
        }
    }

    #[test]
    fn pane_content_rects_are_the_border_inset_of_the_drawn_panes() {
        // The mouse hit-test maps clicks against these rects, so each must be
        // the pane rect panes_layout draws, inset one cell per border side, in
        // absolute screen coords — the interior PassageView renders verses into.
        let area = Rect::new(0, 0, 200, 40);
        let (_menu, body, _status) = super::split(area);
        for n in 1..=3usize {
            let contents = pane_content_rects(area, n, 80, true);
            let (rects, _) = panes_layout(body, n, 80, true);
            assert_eq!(
                contents.len(),
                rects.len(),
                "one content rect per pane (n={n})"
            );
            for (c, rect) in contents.iter().zip(&rects) {
                assert_eq!(c.x, rect.x + 1, "inset left by border (n={n})");
                assert_eq!(c.y, rect.y + 1, "inset top by border (n={n})");
                assert_eq!(
                    c.width,
                    rect.width.saturating_sub(2),
                    "interior width (n={n})"
                );
                assert_eq!(
                    c.height,
                    rect.height.saturating_sub(2),
                    "interior height (n={n})"
                );
            }
        }
    }

    #[test]
    fn min_pane_interior_matches_narrowest_layout_column() {
        // The open-pane guard must check the *actual* narrowest column width
        // panes_layout would produce, not an over-estimate — otherwise it can
        // approve a split that then renders a sub-readable sliver.
        for &total in &[60u16, 84, 112, 137, 200] {
            for n in 2..=4usize {
                let (rects, _) = panes_layout(Rect::new(0, 1, total, 20), n, 80, false);
                let narrowest = rects.iter().map(|r| r.width).min().unwrap();
                assert_eq!(
                    super::min_pane_interior(total, n),
                    narrowest,
                    "guard width must equal the narrowest rendered column (total={total}, n={n})"
                );
            }
        }
    }
}
