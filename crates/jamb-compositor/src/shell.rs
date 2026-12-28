//! The windows of the apps and the bars.

use std::sync::atomic::Ordering;

use jamb_control::{BAR_HEIGHT, CARD, LEVEL, LOCK, State};
use jamb_desk::{Place, Rect, WindowId};
use smithay::desktop::{
    PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window, WindowSurfaceType,
    find_popup_root_surface, get_popup_toplevel_coords,
};
use smithay::input::Seat;
use smithay::input::pointer::Focus;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Serial};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    XdgToplevelSurfaceData,
};
use smithay::{delegate_xdg_decoration, delegate_xdg_shell};

use crate::capture::Source;
use crate::frame::Edge;
use crate::overlay::Overlay;
use crate::state::{Client, Jamb, Opened, Resize};

/// The layer of the bars, above the windows of the apps.
const BAR_LAYER: u8 = 60;

impl Jamb {
    /// Returns the window of a surface.
    pub fn id_of(&self, surface: &WlSurface) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, opened)| is_surface_of(&opened.window, surface))
            .map(|(id, _)| *id)
    }

    fn unopened(&self, surface: &WlSurface) -> Option<usize> {
        self.unopened.iter().position(|window| is_surface_of(window, surface))
    }

    /// Returns the window or the bar at a position, with the surface and its position.
    pub fn surface_at(&self, at: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let (window, origin) = self.space.element_under(at)?;
        if self.is_locked() && !self.lock.as_ref().is_some_and(|lock| lock.has(window)) {
            return None;
        }
        let modal = self.overlay.as_ref().filter(|overlay| overlay.is_modal());
        if !self.is_locked() && modal.is_some_and(|overlay| overlay.window() != Some(window)) {
            return None;
        }
        let (surface, offset) =
            window.surface_under(at - origin.to_f64(), WindowSurfaceType::ALL)?;
        Some((surface, (offset + origin).to_f64()))
    }

    /// Applies the desk to the windows, the focus and the bar.
    pub fn arrange(&mut self) {
        self.arrange_windows();
        self.refresh_pointer();
    }

    /// Does the same as [`Self::arrange`], but leaves the pointer alone. A pointer grab holds the lock of the
    /// pointer, so it can only call this function.
    pub fn arrange_windows(&mut self) {
        let stack = self.desk.stack();
        let focused = self.desk.focused();
        for (id, opened) in &self.windows {
            if !stack.iter().any(|(visible, _)| visible == id) {
                self.space.unmap_elem(&opened.window);
                activate(&opened.window, false);
            }
        }
        for (id, rect) in stack {
            let Some(opened) = self.windows.get(&id) else {
                continue;
            };
            let place = self.desk.window(id).and_then(|window| window.place);
            activate(&opened.window, focused == Some(id));
            configure(opened, rect, place);
            let size = opened.window.geometry().size;
            let mut location = (rect.x, rect.y);
            if let Some(resize) = opened.resize {
                if resize.left {
                    location.0 = rect.right() - size.w;
                }
                if resize.top {
                    location.1 = rect.bottom() - size.h;
                }
            }
            self.space.map_element(opened.window.clone(), location, false);
        }
        self.arrange_bars();
        self.place_cards();
        self.place_overlay();
        self.place_lock();
        self.focus_keyboard();
        self.report();
        self.queue_draw();
    }

    fn arrange_bars(&mut self) {
        for bar in &self.bars {
            let name = title(bar);
            let Some(output) = self.desk.outputs().iter().find(|output| output.name == name) else {
                self.space.unmap_elem(bar);
                continue;
            };
            let rect = output.rect;
            if let Some(toplevel) = bar.toplevel() {
                toplevel.with_pending_state(|state| {
                    state.size = Some((rect.w, BAR_HEIGHT).into());
                    set_tiled(&mut state.states);
                });
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_pending_configure();
                }
            }
            self.space.map_element(bar.clone(), (rect.x, rect.y), false);
        }
    }

    /// Reports the state of the desktop to the components.
    pub fn report(&mut self) {
        let active = self.desk.active_output().map(|output| output.name.clone());
        let focused = self.desk.focused();
        let outputs = self.desk.outputs().iter().map(|output| jamb_control::Output {
            name: output.name.clone(),
            workspace: output.workspace,
            active: active.as_ref() == Some(&output.name),
        });
        let windows = self.desk.windows().iter().map(|window| {
            let opened = self.windows.get(&window.id);
            jamb_control::Window {
                id: window.id,
                workspace: window.workspace,
                title: opened.map_or_else(String::new, |opened| title(&opened.window)),
                app_id: opened.map_or_else(String::new, |opened| app_id(&opened.window)),
                hidden: window.hidden,
                focused: focused == Some(window.id),
                handle: opened.map_or_else(String::new, |opened| opened.handle.identifier()),
            }
        });
        let state = State {
            scheme: self.settings.scheme,
            outputs: outputs.collect(),
            windows: windows.collect(),
            recent: self.desk.recent().to_vec(),
            actions: self.settings.actions(),
            panel: self.overlay.as_ref().and_then(Overlay::panel).cloned(),
            unread: self.unread.clone(),
            level: self.levels.shown,
            locked: self.is_locked(),
            caps_lock: self.keyboard.modifier_state().caps_lock,
            sharing: self.captures.sharing(),
            awake: self.idle.awake,
        };
        self.control.report(state);
        self.keep_session();
    }

    pub fn app_id_of(&self, id: WindowId) -> Option<String> {
        Some(app_id(&self.windows.get(&id)?.window))
    }

    /// Handles a new frame of a window.
    pub fn commit_toplevel(&mut self, surface: &WlSurface) {
        if let Some(index) = self.unopened(surface) {
            self.commit_unopened(index);
        } else if let Some(id) = self.id_of(surface) {
            self.commit_window(id);
        } else if !self.commit_overlay(surface)
            && !self.commit_card(surface)
            && !self.commit_lock(surface)
        {
            self.commit_bar(surface);
        }
    }

    fn commit_bar(&mut self, surface: &WlSurface) {
        let Some(index) = self.bars.iter().position(|bar| is_surface_of(bar, surface)) else {
            return;
        };
        // The first commit comes after the name of the app, and before the first frame.
        let window = self.bars.remove(index);
        let name = app_id(&window);
        if Overlay::has_name(&name) {
            self.adopt_overlay(&window, &name);
            self.commit_overlay(surface);
        } else if name == LOCK {
            self.adopt_lock_window(&window);
            self.commit_lock(surface);
        } else if name == CARD || name == LEVEL {
            self.adopt_card(window.clone(), name == LEVEL);
            self.commit_card(surface);
        } else {
            window.on_commit();
            self.bars.insert(index, window.clone());
        }
        // A component waits for this answer without an end, also if its window has no place: the user has closed the
        // launcher already, or the monitor of a lock screen is gone.
        if let Some(toplevel) =
            window.toplevel().filter(|toplevel| !toplevel.is_initial_configure_sent())
        {
            toplevel.send_configure();
        }
    }

    fn commit_unopened(&mut self, index: usize) {
        let Some(window) = self.unopened.get(index).cloned() else {
            return;
        };
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        window.on_commit();
        if !toplevel.is_initial_configure_sent() {
            let bounds = self.desk.largest();
            toplevel.with_pending_state(|state| {
                state.bounds = bounds.map(|rect| (rect.w, rect.h).into());
                state.decoration_mode = Some(Mode::ServerSide);
                set_tiled(&mut state.states);
            });
            toplevel.send_configure();
            return;
        }
        let size = window.geometry().size;
        if size.w <= 0 || size.h <= 0 {
            return;
        }
        self.unopened.remove(index);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.desk.open(id, (size.w, size.h));
        self.restore_window(id, &app_id(&window));
        let handle = self.captures.windows.new_toplevel::<Self>(title(&window), app_id(&window));
        self.windows.insert(id, Opened { window, handle, edge: Edge::default(), resize: None });
        self.arrange();
    }

    fn commit_window(&mut self, id: WindowId) {
        let Some(opened) = self.windows.get(&id) else {
            return;
        };
        opened.window.on_commit();
        let (Some(toplevel), Some(rect)) = (opened.window.toplevel(), self.desk.rect(id)) else {
            return;
        };
        if !is_settled(toplevel) {
            return;
        }
        let size = opened.window.geometry().size;
        if let Some(resize) = opened.resize {
            // The app can confirm an older size while the drag continues. The next size follows then.
            if confirmed_size(toplevel) == Some((rect.w, rect.h))
                && (rect.w, rect.h) != (size.w, size.h)
            {
                let x = if resize.left { rect.right() - size.w } else { rect.x };
                let y = if resize.top { rect.bottom() - size.h } else { rect.y };
                self.desk.float(id, Rect::new(x, y, size.w, size.h));
            }
            self.arrange();
            if !self.pointer.is_grabbed() {
                self.finish_resize(id);
            }
        } else if (rect.w, rect.h) != (size.w, size.h) {
            self.desk.resized(id, (size.w, size.h));
            self.arrange();
        }
    }

    /// Ends a resize if the app has drawn its last size.
    pub fn finish_resize(&mut self, id: WindowId) {
        let Some(rect) = self.desk.rect(id) else {
            return;
        };
        if let Some(opened) = self.windows.get_mut(&id)
            && let Some(toplevel) = opened.window.toplevel()
            && is_settled(toplevel)
            && confirmed_size(toplevel) == Some((rect.w, rect.h))
        {
            opened.resize = None;
        }
    }

    fn unconstrain(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Some(window) = self.space.elements().find(|window| is_surface_of(window, &root)) else {
            return;
        };
        let Some(location) = self.space.element_location(window) else {
            return;
        };
        let output = self.space.outputs_for_element(window).into_iter().next();
        let Some(area) = output.and_then(|output| self.space.output_geometry(&output)) else {
            return;
        };
        let mut target: Rectangle<i32, Logical> = area;
        target.loc -= location + get_popup_toplevel_coords(&kind);
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }

    fn is_component(&self, surface: &WlSurface) -> bool {
        let client = self.display.get_client(surface.id()).ok();
        client.is_some_and(|client| client.get_data::<Client>().is_some_and(|data| data.component))
    }
}

pub fn is_surface_of(window: &Window, surface: &WlSurface) -> bool {
    window.toplevel().is_some_and(|toplevel| toplevel.wl_surface() == surface)
}

/// The app has drawn the last size that the compositor sent.
fn is_settled(toplevel: &ToplevelSurface) -> bool {
    !toplevel.has_pending_changes()
        && with_states(toplevel.wl_surface(), |states| {
            let data = states.data_map.get::<XdgToplevelSurfaceData>();
            data.and_then(|data| data.lock().ok())
                .is_some_and(|attributes| attributes.pending_configures().is_empty())
        })
}

/// The last size that the app has confirmed.
fn confirmed_size(toplevel: &ToplevelSurface) -> Option<(i32, i32)> {
    toplevel.current_state().size.map(|size| (size.w, size.h))
}

fn attribute(window: &Window, read: impl Fn(&XdgToplevelSurfaceData) -> Option<String>) -> String {
    let surface = window.toplevel().map(ToplevelSurface::wl_surface);
    surface
        .and_then(|surface| {
            with_states(surface, |states| {
                states.data_map.get::<XdgToplevelSurfaceData>().and_then(&read)
            })
        })
        .unwrap_or_default()
}

pub fn title(window: &Window) -> String {
    attribute(window, |data| data.lock().ok()?.title.clone())
}

fn app_id(window: &Window) -> String {
    attribute(window, |data| data.lock().ok()?.app_id.clone())
}

fn activate(window: &Window, active: bool) {
    window.set_activated(active);
    if let Some(toplevel) = window.toplevel() {
        toplevel.send_pending_configure();
    }
}

fn configure(opened: &Opened, rect: Rect, place: Option<Place>) {
    let Some(toplevel) = opened.window.toplevel() else {
        return;
    };
    // A resize waits for each frame of the app, so that the sizes do not pile up.
    if opened.resize.is_some() && !is_settled(toplevel) {
        return;
    }
    toplevel.with_pending_state(|state| {
        state.size = Some((rect.w, rect.h).into());
        if place == Some(Place::Maximized) {
            state.states.set(xdg_toplevel::State::Maximized);
        } else {
            state.states.unset(xdg_toplevel::State::Maximized);
        }
    });
    toplevel.send_pending_configure();
}

/// Marks all edges as tiled, so that GTK draws no shadow and no round corners.
fn set_tiled(states: &mut smithay::wayland::shell::xdg::ToplevelStateSet) {
    use xdg_toplevel::State::{TiledBottom, TiledLeft, TiledRight, TiledTop};
    for state in [TiledLeft, TiledRight, TiledTop, TiledBottom] {
        states.set(state);
    }
}

impl XdgShellHandler for Jamb {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.protocols.shell
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let component = self.is_component(surface.wl_surface());
        let window = Window::new_wayland_window(surface);
        if component {
            window.override_z_index(BAR_LAYER);
            self.bars.push(window);
        } else {
            self.unopened.push(window);
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let surface = surface.wl_surface();
        self.unopened.retain(|window| !is_surface_of(window, surface));
        if let Some(bar) = self.bars.iter().position(|bar| is_surface_of(bar, surface)) {
            let bar = self.bars.remove(bar);
            self.space.unmap_elem(&bar);
        }
        self.close_card(surface);
        self.close_lock_window(surface);
        if self.overlay.as_ref().is_some_and(|overlay| overlay.owns(surface)) {
            self.close_overlay();
        }
        if let Some(id) = self.id_of(surface) {
            self.desk.close(id);
            if let Some(opened) = self.windows.remove(&id) {
                self.space.unmap_elem(&opened.window);
                self.captures.windows.remove_toplevel(&opened.handle);
            }
            self.forget_source(&Source::Window(id));
        }
        self.arrange();
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        if self.bars.iter().any(|bar| is_surface_of(bar, surface.wl_surface())) {
            self.arrange_bars();
        } else {
            self.place_lock();
            self.name_window(&surface);
            self.report();
        }
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.name_window(&surface);
        self.report();
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain(&surface);
        if let Err(error) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            tracing::warn!("Could not open a menu: {error}");
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain(&surface);
        surface.send_repositioned(token);
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.menu_closed = true;
        self.queue_draw();
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat).filter(|_| !self.is_locked()) else {
            surface.send_popup_done();
            return;
        };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else {
            return;
        };
        self.menu = Some(grab.clone());
        let previous = grab.previous_serial().unwrap_or(serial);
        let (keyboard, pointer) = (self.keyboard.clone(), self.pointer.clone());
        let foreign_keyboard =
            keyboard.is_grabbed() && !keyboard.has_grab(serial) && !keyboard.has_grab(previous);
        let foreign_pointer =
            pointer.is_grabbed() && !pointer.has_grab(serial) && !pointer.has_grab(previous);
        if foreign_keyboard || foreign_pointer {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        keyboard.set_focus(self, grab.current_grab(), serial);
        keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        if let Some(id) = self.id_of(surface.wl_surface()).filter(|_| self.pointer.has_grab(serial))
        {
            self.start_drag(id, None, serial);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        use xdg_toplevel::ResizeEdge::{
            Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight,
        };
        let resize = Resize {
            left: matches!(edges, Left | TopLeft | BottomLeft),
            right: matches!(edges, Right | TopRight | BottomRight),
            top: matches!(edges, Top | TopLeft | TopRight),
            bottom: matches!(edges, Bottom | BottomLeft | BottomRight),
        };
        if let Some(id) = self.id_of(surface.wl_surface()).filter(|_| self.pointer.has_grab(serial))
        {
            self.start_drag(id, Some(resize), serial);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.set_maximized(&surface, true);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.set_maximized(&surface, false);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        surface.send_configure();
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.id_of(surface.wl_surface()) {
            self.desk.hide(id);
            self.arrange();
        }
    }
}

impl Jamb {
    /// Reports the present names of a window to the components that capture windows.
    fn name_window(&self, surface: &ToplevelSurface) {
        let opened = self.id_of(surface.wl_surface()).and_then(|id| self.windows.get(&id));
        if let Some(opened) = opened {
            opened.handle.send_title(&title(&opened.window));
            opened.handle.send_app_id(&app_id(&opened.window));
            opened.handle.send_done();
        }
    }

    fn set_maximized(&mut self, surface: &ToplevelSurface, maximized: bool) {
        if let Some(id) = self.id_of(surface.wl_surface()) {
            self.desk.set_place(id, maximized.then_some(Place::Maximized));
            self.arrange();
            // The protocol requires a reply, also without a change.
            surface.send_configure();
        }
    }
}

impl XdgDecorationHandler for Jamb {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(Mode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: Mode) {
        self.new_decoration(toplevel);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.new_decoration(toplevel);
    }
}

delegate_xdg_shell!(Jamb);
delegate_xdg_decoration!(Jamb);
