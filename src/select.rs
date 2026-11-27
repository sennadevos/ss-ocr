//! The selection: what the user is doing, and which rectangles that puts on screen.
//!
//! No Wayland here. Input arrives as plain calls, and [`Selection::layout`] answers with the
//! position of every rectangle of the overlay, in the output's logical coordinates. The look
//! is specified in `docs/overlay-design.md` and shown in `docs/overlay-mockup.html`.

use crate::geometry::Rect;

/// A drag shorter than this, in either direction, is a cancel rather than a selection.
const MIN_SIZE: i32 = 4;
const CORNER_LENGTH: i32 = 14;
const CORNER_THICKNESS: i32 = 3;
/// How far the corner brackets sit outside the selection.
const CORNER_OFFSET: i32 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Paint {
    /// Black at 35%: the whole output while nothing is selected yet.
    Dim35,
    /// Black at 55%: everything but the selection while dragging.
    Dim55,
    White,
    /// Black at 75%: the line around the white outline, for light backgrounds.
    Black75,
    /// White at 40%: the guides through the pointer.
    White40,
}

/// One slot per rectangle the overlay can show on an output. Later slots are drawn on top.
pub const SLOTS: usize = 24;
const IDLE_DIM: usize = 0;
const OTHER_DIM: usize = 1;
const AROUND: usize = 2; // 4: top, bottom, left, right
const OUTER: usize = 6; // 4
const INNER: usize = 10; // 4
const CORNERS: usize = 14; // 8
const GUIDES: usize = 22; // 2

/// The colour of each slot. Fixed, so a slot's buffer never changes.
pub const fn paint(slot: usize) -> Paint {
    match slot {
        IDLE_DIM => Paint::Dim35,
        OTHER_DIM..OUTER => Paint::Dim55,
        OUTER..INNER => Paint::Black75,
        INNER..GUIDES => Paint::White,
        _ => Paint::White40,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Waiting for a press. `pointer` is the output and position a mouse hovers at, if any.
    Idle {
        pointer: Option<(usize, i32, i32)>,
    },
    Dragging {
        output: usize,
        start: (i32, i32),
        now: (i32, i32),
    },
    /// A rectangle on `output`, in its logical coordinates.
    Done {
        output: usize,
        rect: Rect,
    },
    Cancelled,
}

#[derive(Debug)]
pub struct Selection {
    pub phase: Phase,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            phase: Phase::Idle { pointer: None },
        }
    }
}

/// The rectangle between two points, kept inside an output of `size`.
fn span(a: (i32, i32), b: (i32, i32), size: (i32, i32)) -> Rect {
    let clamp = |p: (i32, i32)| (p.0.clamp(0, size.0), p.1.clamp(0, size.1));
    let (a, b) = (clamp(a), clamp(b));
    Rect::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

impl Selection {
    /// A mouse moved over `output` with no button held.
    pub fn hover(&mut self, output: usize, x: i32, y: i32) {
        if let Phase::Idle { pointer } = &mut self.phase {
            *pointer = Some((output, x, y));
        }
    }

    /// The mouse left the overlay.
    pub fn leave(&mut self) {
        if let Phase::Idle { pointer } = &mut self.phase {
            *pointer = None;
        }
    }

    /// Button or finger down on `output`.
    pub fn press(&mut self, output: usize, x: i32, y: i32) {
        if matches!(self.phase, Phase::Idle { .. }) {
            self.phase = Phase::Dragging {
                output,
                start: (x, y),
                now: (x, y),
            };
        }
    }

    /// The pointer or finger moved while down. Positions outside the output are fine.
    pub fn drag(&mut self, x: i32, y: i32) {
        if let Phase::Dragging { now, .. } = &mut self.phase {
            *now = (x, y);
        }
    }

    /// Button or finger up. `size` is the logical size of the output the drag is on.
    pub fn release(&mut self, size: (i32, i32)) {
        if let Phase::Dragging { output, start, now } = self.phase {
            let rect = span(start, now, size);
            self.phase = if rect.w < MIN_SIZE || rect.h < MIN_SIZE {
                Phase::Cancelled
            } else {
                Phase::Done { output, rect }
            };
        }
    }

    /// The compositor took the touch away: back to waiting, nothing selected.
    pub fn abort(&mut self) {
        if matches!(self.phase, Phase::Dragging { .. }) {
            self.phase = Phase::Idle { pointer: None };
        }
    }

    pub fn cancel(&mut self) {
        if !matches!(self.phase, Phase::Done { .. }) {
            self.phase = Phase::Cancelled;
        }
    }

    pub fn dragging_on(&self) -> Option<usize> {
        match self.phase {
            Phase::Dragging { output, .. } => Some(output),
            _ => None,
        }
    }

    pub fn finished(&self) -> bool {
        matches!(self.phase, Phase::Done { .. } | Phase::Cancelled)
    }

    /// Every rectangle to show on `output`, whose logical size is `size`. Rectangles are
    /// clipped to the output: a subsurface hanging over the edge would show on its neighbour.
    pub fn layout(&self, output: usize, size: (i32, i32)) -> [Option<Rect>; SLOTS] {
        let mut slots = [None; SLOTS];
        let (width, height) = size;
        let mut put =
            |slot: usize, x: i32, y: i32, w: i32, h: i32| slots[slot] = Rect::new(x, y, w, h).clip(width, height);
        match self.phase {
            Phase::Idle { pointer } => {
                put(IDLE_DIM, 0, 0, width, height);
                if let Some((on, x, y)) = pointer
                    && on == output
                {
                    put(GUIDES, 0, y, width, 1);
                    put(GUIDES + 1, x, 0, 1, height);
                }
            }
            Phase::Dragging { output: on, .. } if on != output => put(OTHER_DIM, 0, 0, width, height),
            Phase::Dragging { start, now, .. } => {
                let Rect { x, y, w, h } = span(start, now, size);
                put(AROUND, 0, 0, width, y);
                put(AROUND + 1, 0, y + h, width, height - y - h);
                put(AROUND + 2, 0, y, x, h);
                put(AROUND + 3, x + w, y, width - x - w, h);
                for (first, grow) in [(OUTER, 2), (INNER, 1)] {
                    let (x, y, w, h) = (x - grow, y - grow, w + 2 * grow, h + 2 * grow);
                    put(first, x, y, w, 1);
                    put(first + 1, x, y + h - 1, w, 1);
                    put(first + 2, x, y + 1, 1, h - 2);
                    put(first + 3, x + w - 1, y + 1, 1, h - 2);
                }
                let (l, t, o) = (CORNER_LENGTH, CORNER_THICKNESS, CORNER_OFFSET);
                let (left, top, right, bottom) = (x - o, y - o, x + w + o, y + h + o);
                put(CORNERS, left, top, l, t);
                put(CORNERS + 1, left, top, t, l);
                put(CORNERS + 2, right - l, top, l, t);
                put(CORNERS + 3, right - t, top, t, l);
                put(CORNERS + 4, left, bottom - t, l, t);
                put(CORNERS + 5, left, bottom - l, t, l);
                put(CORNERS + 6, right - l, bottom - t, l, t);
                put(CORNERS + 7, right - t, bottom - l, t, l);
            }
            Phase::Done { .. } | Phase::Cancelled => {}
        }
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (i32, i32) = (800, 600);

    fn shown(s: &Selection, output: usize) -> Vec<(usize, Rect)> {
        s.layout(output, SIZE)
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.map(|r| (i, r)))
            .collect()
    }

    #[test]
    fn slots_have_the_colours_of_the_design() {
        assert_eq!(paint(IDLE_DIM), Paint::Dim35);
        assert!((OTHER_DIM..OUTER).all(|s| paint(s) == Paint::Dim55));
        assert!((OUTER..INNER).all(|s| paint(s) == Paint::Black75));
        assert!((INNER..GUIDES).all(|s| paint(s) == Paint::White));
        assert!((GUIDES..SLOTS).all(|s| paint(s) == Paint::White40));
    }

    #[test]
    fn idle_dims_everything_and_guides_follow_the_mouse_on_its_output_only() {
        let mut s = Selection::default();
        assert_eq!(shown(&s, 0), [(IDLE_DIM, Rect::new(0, 0, 800, 600))]);
        s.hover(1, 100, 50);
        assert_eq!(shown(&s, 0), [(IDLE_DIM, Rect::new(0, 0, 800, 600))]);
        assert_eq!(
            shown(&s, 1),
            [
                (IDLE_DIM, Rect::new(0, 0, 800, 600)),
                (GUIDES, Rect::new(0, 50, 800, 1)),
                (GUIDES + 1, Rect::new(100, 0, 1, 600))
            ]
        );
        s.leave();
        assert_eq!(shown(&s, 1).len(), 1);
    }

    #[test]
    fn dragging_leaves_the_selection_clear_and_frames_it() {
        let mut s = Selection::default();
        s.press(0, 300, 200);
        s.drag(100, 100); // up and to the left: the rectangle is still positive
        let l = s.layout(0, SIZE);
        assert_eq!(l[AROUND], Some(Rect::new(0, 0, 800, 100)));
        assert_eq!(l[AROUND + 1], Some(Rect::new(0, 200, 800, 400)));
        assert_eq!(l[AROUND + 2], Some(Rect::new(0, 100, 100, 100)));
        assert_eq!(l[AROUND + 3], Some(Rect::new(300, 100, 500, 100)));
        // White line just outside the selection, black line just outside that.
        assert_eq!(l[INNER], Some(Rect::new(99, 99, 202, 1)));
        assert_eq!(l[INNER + 3], Some(Rect::new(300, 100, 1, 200 - 100)));
        assert_eq!(l[OUTER], Some(Rect::new(98, 98, 204, 1)));
        assert_eq!(l[OUTER + 1], Some(Rect::new(98, 201, 204, 1)));
        assert_eq!(l[CORNERS], Some(Rect::new(97, 97, 14, 3)));
        assert_eq!(l[CORNERS + 7], Some(Rect::new(300, 189, 3, 14)));
        assert!(l[IDLE_DIM].is_none() && l[GUIDES].is_none());
        // Nothing may cover a selected pixel.
        let selection = Rect::new(100, 100, 200, 100);
        for (slot, r) in shown(&s, 0) {
            let apart = r.x >= selection.x + selection.w
                || r.x + r.w <= selection.x
                || r.y >= selection.y + selection.h
                || r.y + r.h <= selection.y;
            assert!(apart, "slot {slot} covers the selection: {r:?}");
        }
        // Other outputs are dimmed as a whole.
        assert_eq!(shown(&s, 1), [(OTHER_DIM, Rect::new(0, 0, 800, 600))]);
    }

    #[test]
    fn nothing_hangs_over_the_edge_of_the_output() {
        let mut s = Selection::default();
        s.press(0, 0, 0);
        s.drag(5000, 5000);
        for (slot, r) in shown(&s, 0) {
            assert!(
                r.x >= 0 && r.y >= 0 && r.x + r.w <= 800 && r.y + r.h <= 600 && r.w > 0 && r.h > 0,
                "slot {slot}: {r:?}"
            );
        }
        s.release(SIZE);
        assert_eq!(
            s.phase,
            Phase::Done {
                output: 0,
                rect: Rect::new(0, 0, 800, 600)
            }
        );
    }

    #[test]
    fn release_selects_and_a_click_cancels() {
        let mut s = Selection::default();
        s.press(2, 10, 10);
        s.drag(60, 40);
        assert_eq!(s.dragging_on(), Some(2));
        s.release(SIZE);
        assert_eq!(
            s.phase,
            Phase::Done {
                output: 2,
                rect: Rect::new(10, 10, 50, 30)
            }
        );
        assert!(s.finished());
        assert!(shown(&s, 2).is_empty());
        s.cancel(); // too late to cancel
        assert!(matches!(s.phase, Phase::Done { .. }));

        let mut s = Selection::default();
        s.press(0, 10, 10);
        s.drag(12, 300);
        s.release(SIZE);
        assert_eq!(s.phase, Phase::Cancelled);
    }

    #[test]
    fn cancel_and_abort() {
        let mut s = Selection::default();
        s.press(0, 10, 10);
        s.abort();
        assert_eq!(s.phase, Phase::Idle { pointer: None });
        s.press(0, 10, 10);
        s.cancel();
        assert_eq!(s.phase, Phase::Cancelled);
        assert!(shown(&s, 0).is_empty());
        // Input after the end changes nothing.
        s.press(0, 1, 1);
        s.hover(0, 1, 1);
        assert_eq!(s.phase, Phase::Cancelled);
    }

    #[test]
    fn a_second_press_does_not_restart_a_drag() {
        let mut s = Selection::default();
        s.press(0, 10, 10);
        s.press(1, 99, 99);
        assert_eq!(s.dragging_on(), Some(0));
    }
}
