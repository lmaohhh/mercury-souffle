//! Turn-anchored scroll preservation for the conversation transcript.
//!
//! Tracks the currently visible turn and relative offset within that turn so
//! screen switches, pane toggles, HUD transitions, and transcript width reflows
//! restore the reader's exact reading position instead of resetting to 0.0 or
//! drifting to an earlier turn when lines wrap.
use iced::{
    Rectangle, Task, Vector,
    advanced::widget::{
        self, Id, Operation,
        operation::{Outcome, Scrollable},
    },
    widget::scrollable::AbsoluteOffset,
};

use mercury_engine::{Entry, Turn};
use std::ops::Range;

// A bounded window keeps Markdown parsing, widget layout and scroll
// measurement independent of the number of archived turns.
const PAGE_TURNS: usize = 8;
const PAGE_BYTES: usize = 24 * 1024;
const PAGE_ENTRIES: usize = 64;

#[derive(Debug, Clone, Copy)]
pub(super) enum Direction {
    Earlier,
    Newer,
    Latest,
}

/// Keep a prompt, its tool groups and its reply together, even for a single
/// oversized turn. Long answers and tool runs need smaller pages.
fn page_len<'a>(turns: impl Iterator<Item = &'a Turn>) -> usize {
    let mut count = 0;
    let mut bytes = 0;
    let mut entries = 0;
    for turn in turns.take(PAGE_TURNS) {
        entries += turn.entries.len();
        bytes += turn.prompt.len();
        for entry in &turn.entries {
            bytes += match entry {
                Entry::User { text } | Entry::Assistant { text, .. } => text.len(),
                Entry::Tool { result, .. } => result.len(),
            };
        }
        if count > 0 && (bytes > PAGE_BYTES || entries > PAGE_ENTRIES) {
            break;
        }
        count += 1;
    }
    count
}

pub(super) fn latest(turns: &[Turn]) -> Range<usize> {
    turns.len() - page_len(turns.iter().rev())..turns.len()
}

// Keep the adjacent page for continuity. The opposite edge is evicted so
// reading a whole archive never leaves every turn mounted at once.
pub(super) fn adjacent(turns: &[Turn], old: Range<usize>, direction: Direction) -> Option<(Range<usize>, usize)> {
    let current = &turns[old.clone()];
    match direction {
        Direction::Earlier if old.start > 0 => {
            let start = old.start - page_len(turns[..old.start].iter().rev());
            let end = old.start + page_len(current.iter());
            Some((start..end, old.start - 1))
        }
        Direction::Newer if old.end < turns.len() => {
            let start = old.end - page_len(current.iter().rev());
            let end = old.end + page_len(turns[old.end..].iter());
            Some((start..end, old.end))
        }
        _ => None,
    }
}

/// The most entries one turn renders: a single turn that alone overflows a page still gets
/// that page, so its own rows are capped at what a full page of turns would show.
const TURN_ENTRIES: usize = PAGE_ENTRIES;

/// One oversized turn's rendered rows: the first and last entries with the middle elided,
/// like the engine's tool-result window keeps both ends of long output.
pub(super) struct EntryWindow { head: usize, tail: usize, elided: usize, total: usize }

/// The rows of a turn too long to render whole, or `None` when it fits.
pub(super) fn entry_window(len: usize) -> Option<EntryWindow> {
    if len <= TURN_ENTRIES { return None; }
    let head = TURN_ENTRIES / 2;
    Some(EntryWindow { head, tail: len - head, elided: len - head * 2, total: len })
}

impl EntryWindow {
    /// Whether the entry at `index` renders.
    pub(super) fn rendered(&self, index: usize) -> bool { index < self.head || index >= self.tail }
    /// Whether the elision marker takes the place of the entry at `index`.
    pub(super) fn elides_at(&self, index: usize) -> bool { index == self.head }
    /// The marker between the kept ends, following the engine's omitted-lines convention.
    pub(super) fn marker(&self) -> String {
        crate::tr_format!("[… {} of {} entries omitted]", "[… 已省略 {}/{} 条记录]", "[… 已省略 {}/{} 條記錄]", self.elided, self.total)
    }
}

/// The most lines each end of an opened reasoning fold renders.
const FOLD_LINES: usize = 40;

/// One opened fold's shown text: the first and last `FOLD_LINES` lines with the middle
/// elided, following the engine's tool-result convention of keeping both ends of long
/// output. The fold's scrollable is 220px tall, but the text widget typesets every byte it
/// is given, so a whole trace would be laid out per frame.
pub(super) fn fold_window(text: &str) -> String {
    let mut starts = Vec::new();
    let mut at = 0;
    while at < text.len() {
        starts.push(at);
        at = text[at..].find('\n').map_or(text.len(), |found| at + found + 1);
    }
    if starts.len() <= FOLD_LINES * 2 { return text.to_owned(); }
    let head = starts[FOLD_LINES];
    let tail = starts[starts.len() - FOLD_LINES];
    let elided = starts.len() - FOLD_LINES * 2;
    let mut window = String::with_capacity(head + (text.len() - tail) + 96);
    window.push_str(&text[..head]);
    window.push_str(&crate::tr_format!(
        "[… {} bytes ({} of {} lines) omitted]\n",
        "[… 已省略 {} 字节（{}/{} 行）]",
        "[… 已省略 {} 位元組（{}/{} 行）]",
        text[head..tail].len(), elided, starts.len()));
    window.push_str(&text[tail..]);
    window
}

/// Windowed text of the opened reasoning folds, memoized by fold identity and the
/// reasoning length the window was computed from, so a redraw re-derives nothing.
#[derive(Default)]
pub(super) struct Folds {
    windows: std::cell::RefCell<std::collections::HashMap<(u64, usize, usize), (usize, String)>>,
}

/// The most memoized folds before the memo starts over.
const FOLD_LIMIT: usize = 128;

impl Folds {
    /// One opened fold's shown text, recomputed only when the reasoning grew.
    pub(super) fn window(&self, run: u64, turn: usize, entry: usize, thinking: &str) -> String {
        let key = (run, turn, entry);
        let mut windows = self.windows.borrow_mut();
        if windows.get(&key).is_none_or(|(len, _)| *len != thinking.len()) {
            if windows.len() >= FOLD_LIMIT { windows.clear(); }
            windows.insert(key, (thinking.len(), fold_window(thinking)));
        }
        windows.get(&key).map(|(_, window)| window.clone()).unwrap_or_else(|| thinking.to_owned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Anchor {
    pub turn: usize,
    /// Relative position (0.0..=1.0) within `turn` where the viewport top sits.
    pub fraction: f32,
}

pub(super) fn scroll_id(hud: bool) -> &'static str {
    if hud { "hud.conversation" } else { "conversation" }
}

pub(super) fn turn_id(hud: bool, turn: usize) -> Id {
    if hud {
        Id::from(format!("hud.conversation.turn.{turn}"))
    } else {
        Id::from(format!("conversation.turn.{turn}"))
    }
}

/// Measure which turn is currently at the top of the active transcript's viewport.
pub(super) fn measure_anchor(hud: bool, visible: Range<usize>) -> Task<Option<Anchor>> {
    if visible.is_empty() {
        return Task::none();
    }
    let turn_ids = visible.map(|i| (turn_id(hud, i), i)).collect();
    widget::operate(MeasureAnchor {
        scroll_id: Id::new(scroll_id(hud)),
        turn_ids,
        viewport: None,
        turns: Vec::new(),
    })
}

/// Compute the post-reflow scroll offset that keeps `anchor` at the viewport top.
pub(super) fn resolve_anchor(
    hud: bool,
    anchor: Anchor,
    fallback: Option<AbsoluteOffset>,
) -> Task<Option<AbsoluteOffset>> {
    widget::operate(ResolveAnchor {
        scroll_id: Id::new(scroll_id(hud)),
        target_id: turn_id(hud, anchor.turn),
        fraction: anchor.fraction,
        fallback,
        viewport: None,
        found: None,
    })
}

struct MeasureAnchor {
    scroll_id: Id,
    turn_ids: std::collections::HashMap<Id, usize>,
    viewport: Option<(f32, f32)>, // (content_top, scroll_y)
    turns: Vec<(usize, f32, f32)>, // (turn_index, bounds.y, bounds.height)
}

impl Operation<Option<Anchor>> for MeasureAnchor {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Option<Anchor>>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        _bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if id == Some(&self.scroll_id) {
            self.viewport = Some((content_bounds.y, translation.y));
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        let Some(id) = id else { return };
        if let Some(&index) = self.turn_ids.get(id) {
            self.turns.push((index, bounds.y, bounds.height));
        }
    }

    fn finish(&self) -> Outcome<Option<Anchor>> {
        let Some((content_top, scroll_y)) = self.viewport else {
            return Outcome::Some(None);
        };
        if self.turns.is_empty() {
            return Outcome::Some(None);
        }
        let chosen = self
            .turns
            .iter()
            .find(|&&(_, y, height)| (y - content_top) + height > scroll_y)
            .or_else(|| self.turns.last())
            .copied();
        let anchor = chosen.map(|(turn, y, height)| {
            let turn_top = y - content_top;
            let fraction = ((scroll_y - turn_top) / height.max(1.0)).clamp(0.0, 1.0);
            Anchor { turn, fraction }
        });
        Outcome::Some(anchor)
    }
}

struct ResolveAnchor {
    scroll_id: Id,
    target_id: Id,
    fraction: f32,
    fallback: Option<AbsoluteOffset>,
    viewport: Option<(f32, f32)>, // (content_top, max_scroll)
    found: Option<(f32, f32)>,    // (bounds.y, bounds.height)
}

impl Operation<Option<AbsoluteOffset>> for ResolveAnchor {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Option<AbsoluteOffset>>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        _translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if id == Some(&self.scroll_id) {
            let max_scroll = (content_bounds.height - bounds.height).max(0.0);
            self.viewport = Some((content_bounds.y, max_scroll));
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&self.target_id) {
            self.found = Some((bounds.y, bounds.height));
        }
    }

    fn finish(&self) -> Outcome<Option<AbsoluteOffset>> {
        let resolved = match (self.viewport, self.found) {
            (Some((content_top, max_scroll)), Some((y, height))) => {
                let target_y = ((y - content_top) + self.fraction * height).clamp(0.0, max_scroll);
                Some(AbsoluteOffset { x: 0.0, y: target_y })
            }
            _ => self.fallback,
        };
        Outcome::Some(resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::Point;

    struct DummyScrollable;
    impl Scrollable for DummyScrollable {
        fn snap_to(&mut self, _: iced::widget::scrollable::RelativeOffset<Option<f32>>) {}
        fn scroll_to(&mut self, _: iced::widget::scrollable::AbsoluteOffset<Option<f32>>) {}
        fn scroll_by(&mut self, _: AbsoluteOffset, _: Rectangle, _: Rectangle) {}
    }

    #[test]
    fn anchor_tracks_visible_turn_across_width_reflow() {
        // Wide layout: 20 turns, each 200 px tall starting at content_top = 40.0.
        // Viewport top is at scroll_y = 2450.0 -> turn 12 (2400..2600), fraction = 0.25.
        let main_scroll = Id::new(scroll_id(false));
        let mut measure = MeasureAnchor {
            scroll_id: main_scroll.clone(),
            turn_ids: (8..20).map(|i| (turn_id(false, i), i)).collect(),
            viewport: None,
            turns: Vec::new(),
        };
        let mut dummy = DummyScrollable;
        measure.scrollable(
            Some(&main_scroll),
            Rectangle::new(Point::new(0.0, 40.0), iced::Size::new(719.0, 600.0)),
            Rectangle::new(Point::new(0.0, 40.0), iced::Size::new(719.0, 4000.0)),
            Vector::new(0.0, 2450.0),
            &mut dummy,
        );
        for i in 0..20 {
            let id = turn_id(false, i);
            measure.container(
                Some(&id),
                Rectangle::new(Point::new(0.0, 40.0 + i as f32 * 200.0), iced::Size::new(719.0, 200.0)),
            );
        }
        let Outcome::Some(Some(anchor)) = measure.finish() else {
            panic!("expected anchor");
        };
        assert_eq!(anchor.turn, 12);
        assert!((anchor.fraction - 0.25).abs() < 1e-4, "{anchor:?}");

        // Narrow layout (e.g. Files pane opened): earlier turns wrap to 300 px tall each.
        // Turn 12 now starts at 12 * 300 = 3600 px; 25% into turn 12 is 3675 px (not 2450 px!).
        let mut resolve = ResolveAnchor {
            scroll_id: main_scroll.clone(),
            target_id: turn_id(false, anchor.turn),
            fraction: anchor.fraction,
            fallback: Some(AbsoluteOffset { x: 0.0, y: 2450.0 }),
            viewport: None,
            found: None,
        };
        resolve.scrollable(
            Some(&main_scroll),
            Rectangle::new(Point::new(0.0, 40.0), iced::Size::new(481.0, 600.0)),
            Rectangle::new(Point::new(0.0, 40.0), iced::Size::new(481.0, 6000.0)),
            Vector::new(0.0, 0.0),
            &mut dummy,
        );
        for i in 0..20 {
            let id = turn_id(false, i);
            resolve.container(
                Some(&id),
                Rectangle::new(Point::new(0.0, 40.0 + i as f32 * 300.0), iced::Size::new(481.0, 300.0)),
            );
        }
        let Outcome::Some(Some(offset)) = resolve.finish() else {
            panic!("expected resolved offset");
        };
        assert!((offset.y - 3675.0).abs() < 1e-3, "{offset:?}");
    }

    #[test]
    fn dual_window_hud_and_main_transcripts_do_not_mix_bounds() {
        let mut dummy = DummyScrollable;
        let feed = |op: &mut dyn Operation<Option<AbsoluteOffset>>, hud_first: bool, dummy: &mut DummyScrollable| {
            let main_pass = |op: &mut dyn Operation<Option<AbsoluteOffset>>, dummy: &mut DummyScrollable| {
                let id = Id::new(scroll_id(false));
                op.scrollable(
                    Some(&id),
                    Rectangle::new(Point::new(0.0, 40.0), iced::Size::new(719.0, 600.0)),
                    Rectangle::new(Point::new(0.0, 40.0), iced::Size::new(719.0, 5000.0)),
                    Vector::new(0.0, 0.0),
                    dummy,
                );
                for i in 0..25 {
                    let tid = turn_id(false, i);
                    op.container(Some(&tid), Rectangle::new(Point::new(0.0, 40.0 + i as f32 * 200.0), iced::Size::new(719.0, 200.0)));
                }
            };
            let hud_pass = |op: &mut dyn Operation<Option<AbsoluteOffset>>, dummy: &mut DummyScrollable| {
                let id = Id::new(scroll_id(true));
                op.scrollable(
                    Some(&id),
                    Rectangle::new(Point::new(0.0, 10.0), iced::Size::new(480.0, 400.0)),
                    Rectangle::new(Point::new(0.0, 10.0), iced::Size::new(480.0, 8000.0)),
                    Vector::new(0.0, 0.0),
                    dummy,
                );
                for i in 0..25 {
                    let tid = turn_id(true, i);
                    op.container(Some(&tid), Rectangle::new(Point::new(0.0, 10.0 + i as f32 * 320.0), iced::Size::new(480.0, 320.0)));
                }
            };
            if hud_first {
                hud_pass(op, dummy);
                main_pass(op, dummy);
            } else {
                main_pass(op, dummy);
                hud_pass(op, dummy);
            }
        };

        // Opening HUD from turn 12 (fraction 0.5) resolves HUD's turn 12 (12*320 + 160 = 4000) in both orders.
        for hud_first in [false, true] {
            let mut resolve_hud = ResolveAnchor {
                scroll_id: Id::new(scroll_id(true)),
                target_id: turn_id(true, 12),
                fraction: 0.5,
                fallback: None,
                viewport: None,
                found: None,
            };
            feed(&mut resolve_hud, hud_first, &mut dummy);
            let Outcome::Some(Some(offset)) = resolve_hud.finish() else { panic!("expected hud offset") };
            assert!((offset.y - 4000.0).abs() < 1e-3, "hud_first={hud_first}: {offset:?}");
        }

        // Closing HUD from turn 16 (fraction 0.25) resolves main's turn 16 (16*200 + 50 = 3250) in both orders.
        for hud_first in [false, true] {
            let mut resolve_main = ResolveAnchor {
                scroll_id: Id::new(scroll_id(false)),
                target_id: turn_id(false, 16),
                fraction: 0.25,
                fallback: None,
                viewport: None,
                found: None,
            };
            feed(&mut resolve_main, hud_first, &mut dummy);
            let Outcome::Some(Some(offset)) = resolve_main.finish() else { panic!("expected main offset") };
            assert!((offset.y - 3250.0).abs() < 1e-3, "hud_first={hud_first}: {offset:?}");
        }
    }

    #[test]
    fn a_turn_within_the_page_budget_renders_whole_and_a_longer_one_keeps_both_ends() {
        assert!(entry_window(TURN_ENTRIES).is_none(), "a turn that fits a page renders whole");
        let window = entry_window(TURN_ENTRIES + 1).expect("one more entry than a page is windowed");
        assert_eq!((window.head, window.tail, window.elided, window.total),
            (TURN_ENTRIES / 2, TURN_ENTRIES / 2 + 1, 1, TURN_ENTRIES + 1));
        assert!(window.rendered(0) && window.rendered(TURN_ENTRIES), "both ends render");
        assert!(!window.rendered(TURN_ENTRIES / 2), "the middle is elided");
        assert!(window.elides_at(TURN_ENTRIES / 2), "the marker takes the first elided row's place");
        assert!(!window.elides_at(TURN_ENTRIES / 2 + 1), "only the first elided row carries it");
        assert!(window.marker().contains("omitted"), "the elision is marked: {}", window.marker());
    }

    #[test]
    fn a_short_fold_is_shown_whole_and_a_long_one_keeps_both_ends() {
        let short = "one\ntwo\nthree\n";
        assert_eq!(fold_window(short), short, "a fold within the window is unchanged");
        let long: Vec<String> = (0..200).map(|index| format!("line {index}")).collect();
        let window = fold_window(&long.join("\n"));
        assert!(window.starts_with("line 0\nline 1\n"), "the head is kept: {window}");
        assert!(window.ends_with("line 198\nline 199"), "the tail is kept: {window}");
        assert!(!window.contains("line 100\n"), "the middle is elided: {window}");
        assert!(window.contains("omitted"), "the elision is marked: {window}");
    }

    #[test]
    fn a_fold_window_is_recomputed_only_when_the_reasoning_grew() {
        let folds = Folds::default();
        let first = folds.window(0, 0, 1, "one\ntwo\n");
        assert_eq!(folds.window(0, 0, 1, "one\ntwo\n"), first, "an unchanged fold reads its window");
        let grown = folds.window(0, 0, 1, "one\ntwo\nthree\n");
        assert_ne!(grown, first, "a grown fold re-derives its window");
        assert_eq!(folds.window(0, 0, 1, "one\ntwo\nthree\n"), grown, "and keeps it while it stops growing");
    }
}
