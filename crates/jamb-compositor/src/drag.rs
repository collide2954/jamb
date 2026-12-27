//! The move and the resize of a window with the pointer.

use jamb_desk::{Rect, WindowId};
use smithay::backend::input::ButtonState;
use smithay::input::SeatHandler;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, Focus, GestureHoldBeginEvent,
    GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
    GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData,
    MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::utils::{Logical, Point, Serial};

use crate::input::{resize_icon, round};
use crate::state::{Jamb, Resize};

/// The smallest width and height of a window after a drag.
const SMALLEST: i32 = 100;

type Focused = Option<(<Jamb as SeatHandler>::PointerFocus, Point<f64, Logical>)>;

struct Drag {
    start: GrabStartData<Jamb>,
    id: WindowId,
    /// The position of the window at the start.
    rect: Rect,
    /// The edges to move, or none to move the window.
    resize: Option<Resize>,
}

impl Jamb {
    /// Starts a drag from the present position of the pointer.
    pub fn start_drag(&mut self, id: WindowId, resize: Option<Resize>, serial: Serial) {
        let Some(rect) = self.desk.rect(id).filter(|_| !self.is_locked()) else {
            return;
        };
        let pointer = self.pointer.clone();
        let location = pointer.current_location();
        let button = pointer.grab_start_data().map_or(0x110, |start| start.button);
        let start = GrabStartData { focus: None, button, location };
        if resize.is_some()
            && let Some(opened) = self.windows.get_mut(&id)
        {
            opened.resize = resize;
        }
        pointer.set_grab(self, Drag { start, id, rect, resize }, serial, Focus::Clear);
        let icon = resize.map_or(CursorIcon::Grabbing, resize_icon);
        self.cursor = CursorImageStatus::Named(icon);
    }
}

/// Returns the rectangle of a window after a drag of its edges.
fn resized(rect: Rect, edges: Resize, (right, down): (i32, i32)) -> Rect {
    let axis = |start: i32, length: i32, low: bool, high: bool, by: i32| {
        if low {
            let by = by.min(length - SMALLEST);
            (start + by, length - by)
        } else if high {
            (start, (length + by).max(SMALLEST))
        } else {
            (start, length)
        }
    };
    let (x, w) = axis(rect.x, rect.w, edges.left, edges.right, right);
    let (y, h) = axis(rect.y, rect.h, edges.top, edges.bottom, down);
    Rect::new(x, y, w, h)
}

/// Returns the floating rectangle of a placed window, with the pointer at the same part of its width.
fn unplaced(rect: Rect, (w, h): (i32, i32), (x, y): (i32, i32)) -> Rect {
    let left = i64::from(x - rect.x) * i64::from(w) / i64::from(rect.w.max(1));
    Rect::new(x - i32::try_from(left).unwrap_or(0), rect.y.max(y - h + 1), w, h)
}

impl PointerGrab<Jamb> for Drag {
    fn motion(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        _focus: Focused,
        event: &MotionEvent,
    ) {
        handle.motion(jamb, None, event);
        let by = event.location - self.start.location;
        let by = (round(by.x), round(by.y));
        if by == (0, 0) || jamb.desk.window(self.id).is_none() {
            return;
        }
        let placed = jamb.desk.window(self.id).is_some_and(|window| window.place.is_some());
        let rect = if let Some(edges) = self.resize {
            resized(self.rect, edges, by)
        } else {
            if placed && let Some(size) = jamb.desk.floating_size(self.id) {
                let start = (round(self.start.location.x), round(self.start.location.y));
                self.rect = unplaced(self.rect, size, start);
            }
            Rect { x: self.rect.x + by.0, y: self.rect.y + by.1, ..self.rect }
        };
        jamb.desk.float(self.id, rect);
        jamb.desk.activate_output_at(round(event.location.x), round(event.location.y));
        jamb.arrange_windows();
    }

    fn relative_motion(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        _focus: Focused,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(jamb, None, event);
    }

    fn button(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &ButtonEvent,
    ) {
        handle.button(jamb, event);
        if event.state == ButtonState::Released && handle.current_pressed().is_empty() {
            handle.unset_grab(self, jamb, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        frame: AxisFrame,
    ) {
        handle.axis(jamb, frame);
    }

    fn frame(&mut self, jamb: &mut Jamb, handle: &mut PointerInnerHandle<'_, Jamb>) {
        handle.frame(jamb);
    }

    fn gesture_swipe_begin(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(jamb, event);
    }

    fn gesture_swipe_update(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(jamb, event);
    }

    fn gesture_swipe_end(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(jamb, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(jamb, event);
    }

    fn gesture_pinch_update(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(jamb, event);
    }

    fn gesture_pinch_end(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(jamb, event);
    }

    fn gesture_hold_begin(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(jamb, event);
    }

    fn gesture_hold_end(
        &mut self,
        jamb: &mut Jamb,
        handle: &mut PointerInnerHandle<'_, Jamb>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(jamb, event);
    }

    fn start_data(&self) -> &GrabStartData<Jamb> {
        &self.start
    }

    fn unset(&mut self, jamb: &mut Jamb) {
        jamb.cursor = CursorImageStatus::default_named();
        jamb.finish_resize(self.id);
        jamb.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect::new(100, 100, 400, 300);

    #[test]
    fn the_opposite_edge_stays_in_place() {
        let left_top = Resize { left: true, top: true, ..Resize::default() };
        assert_eq!(resized(WINDOW, left_top, (50, -20)), Rect::new(150, 80, 350, 320));
        let right = Resize { right: true, ..Resize::default() };
        assert_eq!(resized(WINDOW, right, (50, 99)), Rect::new(100, 100, 450, 300));
    }

    #[test]
    fn a_window_does_not_get_too_small() {
        let left = Resize { left: true, ..Resize::default() };
        assert_eq!(resized(WINDOW, left, (900, 0)), Rect::new(400, 100, 100, 300));
        let bottom = Resize { bottom: true, ..Resize::default() };
        assert_eq!(resized(WINDOW, bottom, (0, -900)), Rect::new(100, 100, 400, 100));
    }

    #[test]
    fn a_placed_window_floats_below_the_pointer() {
        let maximized = Rect::new(0, 26, 1920, 1054);
        assert_eq!(unplaced(maximized, (800, 600), (960, 40)), Rect::new(560, 26, 800, 600));
        let low = unplaced(maximized, (800, 600), (1919, 1000));
        assert!(low.contains(Rect::new(1919, 1000, 1, 1)), "{low:?}");
    }
}
