//! The keyboard and the pointer.

use jamb_control::OpenPanel;
use jamb_desk::{Rect, WindowId};
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Device, DeviceCapability, Event,
    InputBackend, InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
    PointerMotionEvent, Switch, SwitchState, SwitchToggleEvent,
};
use smithay::input::keyboard::{FilterResult, Keycode, Keysym};
use smithay::input::pointer::{AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, MotionEvent};
use smithay::utils::{Logical, Point, SERIAL_COUNTER};

use crate::apps;
use crate::overlay::Kind;
use crate::settings::Action;
use crate::state::{Jamb, Resize};
use crate::x11::is_same_app;

pub const BUTTON_LEFT: u32 = 0x110;
const BUTTON_RIGHT: u32 = 0x111;

/// The width of the area around a window that resizes it.
const EDGE: i32 = 6;

/// The length of the area at a corner that resizes in both directions.
const CORNER: i32 = 24;

enum Pressed {
    Terminal(i32),
    Action(Action),
    Nothing,
}

impl Jamb {
    pub fn handle_input<B: InputBackend>(&mut self, event: InputEvent<B>) {
        if !matches!(event, InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }) {
            self.active();
        }
        match event {
            InputEvent::Keyboard { event } => {
                self.key(event.key_code(), event.state(), event.time_msec());
            }
            InputEvent::PointerMotion { event } => {
                let to = self.pointer.current_location() + event.delta();
                self.point(self.inside_outputs(to), event.time_msec());
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let Some(output) = self.space.outputs().next() else {
                    return;
                };
                let Some(area) = self.space.output_geometry(output) else {
                    return;
                };
                let to = event.position_transformed(area.size) + area.loc.to_f64();
                self.point(self.inside_outputs(to), event.time_msec());
            }
            InputEvent::PointerButton { event } => {
                self.button(event.button_code(), event.state(), event.time_msec());
            }
            InputEvent::PointerAxis { event } => self.scroll::<B>(&event),
            InputEvent::SwitchToggle { event } if event.switch() == Some(Switch::Lid) => {
                self.set_lid(event.state() == SwitchState::On);
            }
            // On another virtual terminal, the lid can open or close without an event. When the session comes back, its
            // switch is a new device, and only a closed lid sends an event.
            InputEvent::DeviceRemoved { device }
                if device.has_capability(DeviceCapability::Switch) =>
            {
                self.lid_closed = false;
            }
            InputEvent::DeviceAdded { device }
                if device.has_capability(DeviceCapability::Switch) =>
            {
                self.events.insert_idle(Self::follow_lid);
            }
            _ => {}
        }
    }

    pub fn key(&mut self, code: Keycode, state: KeyState, time: u32) {
        if state == KeyState::Released {
            self.release_level_key(code);
        }
        if self.keep_key(code, state, time) {
            return;
        }
        let keyboard = self.keyboard.clone();
        let caps_lock = keyboard.modifier_state().caps_lock;
        let serial = SERIAL_COUNTER.next_serial();
        let result = keyboard.input(self, code, state, serial, time, |jamb, modifiers, key| {
            if state == KeyState::Released {
                return match jamb.held.iter().position(|held| *held == code) {
                    Some(index) => {
                        jamb.held.swap_remove(index);
                        FilterResult::Intercept(Pressed::Nothing)
                    }
                    None => FilterResult::Forward,
                };
            }
            let terminal = key.modified_sym().raw().wrapping_sub(Keysym::XF86_Switch_VT_1.raw());
            let pressed = if terminal < 12 {
                Some(Pressed::Terminal(i32::try_from(terminal).unwrap_or(0) + 1))
            } else {
                let symbol = key.raw_latin_sym_or_raw_current_sym();
                let action = symbol.and_then(|symbol| jamb.settings.action(*modifiers, symbol));
                let allowed = action.filter(|action| action.works_locked() || !jamb.is_locked());
                allowed.cloned().map(Pressed::Action)
            };
            match pressed {
                Some(pressed) => {
                    jamb.held.push(code);
                    FilterResult::Intercept(pressed)
                }
                None => FilterResult::Forward,
            }
        });
        // The lock screen tells the user about this key.
        if keyboard.modifier_state().caps_lock != caps_lock {
            self.report();
        }
        match result {
            Some(Pressed::Terminal(number)) => self.backend.switch_terminal(number),
            Some(Pressed::Action(action)) => {
                if let Action::Level(change) = action {
                    self.hold_level_key(code, change);
                }
                self.run(action);
            }
            Some(Pressed::Nothing) | None => {}
        }
    }

    pub fn run(&mut self, action: Action) {
        let is_blocked = self.is_locked() || (self.is_modal() && action != Action::Lock);
        if is_blocked && !action.works_locked() {
            return;
        }
        match action {
            Action::Level(change) => {
                self.change_level(change);
                return;
            }
            Action::Lock => {
                self.lock(true);
                return;
            }
            Action::Run(program) => {
                let app = apps::app_of(&program);
                apps::spawn(self, app, app, &program);
                return;
            }
            Action::Open(list) => {
                self.toggle_overlay(Kind::List(list));
                return;
            }
            Action::Panel(panel) => {
                if let Some(output) = self.desk.active_output().map(|output| output.name.clone()) {
                    self.toggle_overlay(Kind::Panel(OpenPanel { panel, output }));
                }
                return;
            }
            Action::Scheme => {
                self.change_scheme();
                return;
            }
            Action::LogOut => {
                self.signal.stop();
                return;
            }
            Action::Close => {
                let focused = self.desk.focused().and_then(|id| self.windows.get(&id));
                if let Some(toplevel) = focused.and_then(|opened| opened.window.toplevel()) {
                    toplevel.send_close();
                }
                return;
            }
            Action::Hide => {
                if let Some(id) = self.desk.focused() {
                    self.desk.hide(id);
                }
            }
            Action::Focus(direction) => self.desk.focus_towards(direction),
            Action::Place(direction) => self.desk.place_towards(direction),
            Action::Workspace(workspace) => self.desk.show(workspace),
            Action::Send(workspace) => {
                if let Some(id) = self.desk.focused() {
                    self.desk.send(id, workspace);
                }
            }
        }
        self.arrange();
    }

    /// Moves a position to the nearest output.
    pub fn inside_outputs(&self, at: Point<f64, Logical>) -> Point<f64, Logical> {
        let nearest = self.desk.outputs().iter().map(|output| {
            let Rect { x, y, .. } = output.rect;
            let right = f64::from(output.rect.right()) - 1.0;
            let bottom = f64::from(output.rect.bottom()) - 1.0;
            Point::from((at.x.clamp(f64::from(x), right), at.y.clamp(f64::from(y), bottom)))
        });
        let distance = |to: &Point<f64, Logical>| (to.x - at.x).powi(2) + (to.y - at.y).powi(2);
        nearest.min_by(|a, b| distance(a).total_cmp(&distance(b))).unwrap_or(at)
    }

    /// Moves the pointer to a position inside an output.
    pub fn point(&mut self, to: Point<f64, Logical>, time: u32) {
        let focus = self.surface_at(to);
        let edge = if focus.is_none() && !self.is_modal() { self.edge_at(to) } else { None };
        let pointer = self.pointer.clone();
        let event = MotionEvent { location: to, serial: SERIAL_COUNTER.next_serial(), time };
        let uncovered = focus.is_none();
        pointer.motion(self, focus, &event);
        pointer.frame(self);
        if uncovered && !pointer.is_grabbed() {
            let icon = edge.map_or(CursorIcon::Default, |(_, resize)| resize_icon(resize));
            self.cursor = CursorImageStatus::Named(icon);
        }
        self.queue_draw();
    }

    /// Updates the surface below the pointer after the windows have moved.
    pub fn refresh_pointer(&mut self) {
        let at = self.pointer.current_location();
        let below = self.surface_at(at).map(|(surface, _)| surface);
        if !self.pointer.is_grabbed() && self.pointer.current_focus() != below {
            self.point(at, self.milliseconds());
        }
    }

    pub fn button(&mut self, button: u32, state: ButtonState, time: u32) {
        let serial = SERIAL_COUNTER.next_serial();
        let pointer = self.pointer.clone();
        let event = ButtonEvent { button, state, serial, time };
        if state == ButtonState::Released || pointer.is_grabbed() || self.is_locked() {
            pointer.button(self, &event);
            pointer.frame(self);
            return;
        }

        let at = pointer.current_location();
        let mut window = self.space.element_under(at).map(|(window, _)| window.clone());
        if let Some(overlay) = &self.overlay {
            if window.is_some() && window.as_ref() == overlay.window() {
                pointer.button(self, &event);
                pointer.frame(self);
                return;
            }
            if overlay.is_modal() {
                return;
            }
            // A click beside the launcher or a panel closes it. The bar closes a panel itself, because the same click
            // would otherwise open it again.
            let on_bar = window.as_ref().is_some_and(|window| self.bars.contains(window));
            if !on_bar || overlay.panel().is_none() {
                self.close_overlay();
                window = self.space.element_under(at).map(|(window, _)| window.clone());
            }
        }
        let focused = self.keyboard.current_focus();
        let id = window.and_then(|window| self.id_of(window.toplevel()?.wl_surface()));
        let edge = if self.surface_at(at).is_none() { self.edge_at(at) } else { None };
        let (x, y) = (round(at.x), round(at.y));
        self.desk.activate_output_at(x, y);
        if let Some(id) = id.or(edge.map(|(id, _)| id)) {
            self.desk.focus(id);
        }
        self.arrange();
        let next = self.surface_at(at).map(|(surface, _)| surface);
        if let Some(last) = focused
            && next.is_none_or(|next| !is_same_app(&last, &next))
        {
            self.left = None;
            self.click_outside(last);
        }

        let with_super = self.keyboard.modifier_state().logo;
        match (id, edge, button) {
            (Some(id), _, BUTTON_LEFT) if with_super => self.start_drag(id, None, serial),
            (Some(id), _, BUTTON_RIGHT) if with_super => {
                if let Some(rect) = self.desk.rect(id) {
                    self.start_drag(id, Some(nearest_corner(rect, (x, y))), serial);
                }
            }
            (None, Some((id, resize)), BUTTON_LEFT) => self.start_drag(id, Some(resize), serial),
            _ => {
                pointer.button(self, &event);
                pointer.frame(self);
            }
        }
    }

    fn scroll<B: InputBackend>(&mut self, event: &B::PointerAxisEvent) {
        let mut frame = AxisFrame::new(event.time_msec()).source(event.source());
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let steps = event.amount_v120(axis);
            let amount =
                event.amount(axis).or(steps.map(|steps| steps * 15.0 / 120.0)).unwrap_or(0.0);
            if amount != 0.0 {
                frame = frame.relative_direction(axis, event.relative_direction(axis));
                frame = frame.value(axis, amount);
                if let Some(steps) = steps {
                    frame = frame.v120(axis, round(steps));
                }
            } else if event.source() == AxisSource::Finger && event.amount(axis) == Some(0.0) {
                frame = frame.stop(axis);
            }
        }
        let pointer = self.pointer.clone();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// Returns the highest window whose edge is near a position, and the edges that a drag moves.
    fn edge_at(&self, at: Point<f64, Logical>) -> Option<(WindowId, Resize)> {
        let at = (round(at.x), round(at.y));
        self.desk.stack().into_iter().rev().find_map(|(id, rect)| {
            let floats = self.desk.window(id).is_some_and(|window| window.place.is_none());
            edge(rect, at).filter(|_| floats).map(|resize| (id, resize))
        })
    }
}

#[expect(clippy::cast_possible_truncation, reason = "Positions are far below the limit of an i32")]
pub fn round(value: f64) -> i32 {
    value.round() as i32
}

/// Returns the edges of a window that a drag from a position outside of it moves.
fn edge(rect: Rect, (x, y): (i32, i32)) -> Option<Resize> {
    let inside = |rect: Rect| rect.contains(Rect::new(x, y, 1, 1));
    let around = Rect::new(rect.x - EDGE, rect.y - EDGE, rect.w + 2 * EDGE, rect.h + 2 * EDGE);
    if !inside(around) || inside(rect) {
        return None;
    }
    let side = |position: i32, start: i32, end: i32| {
        (
            position < start + CORNER.min((end - start) / 2),
            position >= end - CORNER.min((end - start) / 2),
        )
    };
    let (near_left, near_right) = side(x, rect.x, rect.right());
    let (near_top, near_bottom) = side(y, rect.y, rect.bottom());
    let beside = x < rect.x || x >= rect.right();
    let above = y < rect.y || y >= rect.bottom();
    Some(Resize {
        left: near_left && (above || beside),
        right: near_right && (above || beside),
        top: near_top && (above || beside),
        bottom: near_bottom && (above || beside),
    })
}

fn nearest_corner(rect: Rect, (x, y): (i32, i32)) -> Resize {
    let (center_x, center_y) = rect.center();
    let (left, top) = (x < center_x, y < center_y);
    Resize { left, right: !left, top, bottom: !top }
}

pub fn resize_icon(resize: Resize) -> CursorIcon {
    match resize {
        Resize { left: true, top: true, .. } | Resize { right: true, bottom: true, .. } => {
            CursorIcon::NwseResize
        }
        Resize { left: true, bottom: true, .. } | Resize { right: true, top: true, .. } => {
            CursorIcon::NeswResize
        }
        Resize { left: true, .. } | Resize { right: true, .. } => CursorIcon::EwResize,
        _ => CursorIcon::NsResize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect::new(100, 100, 400, 300);

    fn sides(at: (i32, i32)) -> Option<String> {
        let Resize { left, right, top, bottom } = edge(WINDOW, at)?;
        let names = [(left, 'l'), (right, 'r'), (top, 't'), (bottom, 'b')];
        Some(names.iter().filter(|(set, _)| *set).map(|(_, name)| *name).collect())
    }

    #[test]
    fn each_side_and_corner_resizes_its_edges() {
        for (at, expected) in [
            ((97, 250), "l"),
            ((502, 250), "r"),
            ((300, 97), "t"),
            ((300, 402), "b"),
            ((97, 97), "lt"),
            ((110, 97), "lt"),
            ((97, 110), "lt"),
            ((502, 97), "rt"),
            ((97, 402), "lb"),
            ((490, 402), "rb"),
        ] {
            assert_eq!(sides(at).as_deref(), Some(expected), "{at:?}");
        }
    }

    #[test]
    fn the_inside_and_the_distance_belong_to_no_edge() {
        for at in [(100, 100), (300, 250), (499, 399), (93, 250), (300, 407)] {
            assert_eq!(sides(at), None, "{at:?}");
        }
    }

    #[test]
    fn super_and_the_right_button_move_the_nearest_corner() {
        let corner = nearest_corner(WINDOW, (120, 380));
        assert_eq!(corner, Resize { left: true, bottom: true, ..Resize::default() });
        assert_eq!(resize_icon(corner), CursorIcon::NeswResize);
        assert_eq!(resize_icon(nearest_corner(WINDOW, (480, 380))), CursorIcon::NwseResize);
    }
}
