//! The launcher. Its window is above all others and takes the keyboard.

use std::mem;
use std::time::{Duration, Instant};

use jamb_control::BAR_HEIGHT;
use jamb_desk::{GAP, LINE};
use smithay::backend::input::KeyState;
use smithay::desktop::{PopupUngrabStrategy, Window};
use smithay::input::keyboard::Keycode;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SERIAL_COUNTER;

use crate::render::Line;
use crate::session;
use crate::settings::List;
use crate::shell::is_surface_of;
use crate::state::Jamb;

/// The name by which the compositor recognizes the window.
pub const APP_ID: &str = "jamb-launcher";

/// The layer of the launcher, above the bars.
const LAYER: u8 = 70;

/// The time in which the launcher has to appear.
const PATIENCE: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub struct Launcher {
    number: u64,
    list: List,
    started: Instant,
    window: Option<Window>,
    pub line: Line,
    /// The window has its first frame, and the keyboard focus.
    shown: bool,
    /// The keys since the start, which belong to the launcher and not to the window below it.
    keys: Vec<(Keycode, KeyState, u32)>,
}

impl Launcher {
    /// Returns the window as soon as it is on the screen.
    pub fn window(&self) -> Option<&Window> {
        self.window.as_ref().filter(|_| self.shown)
    }

    pub fn owns(&self, surface: &WlSurface) -> bool {
        self.window.as_ref().is_some_and(|window| is_surface_of(window, surface))
    }
}

impl Jamb {
    /// Opens a list. The key of the present list closes it.
    pub fn open_list(&mut self, list: List) {
        let present = self.launcher.as_ref().map(|launcher| launcher.list);
        self.close_launcher();
        if present == Some(list) || !session::launch(self, list) {
            return;
        }
        if let Some(mut menu) = self.menu.take().filter(|menu| !menu.has_ended()) {
            menu.ungrab(PopupUngrabStrategy::All);
            // The grabs last until the app destroys its menu, and an app can be slow.
            let (keyboard, pointer) = (self.keyboard.clone(), self.pointer.clone());
            keyboard.unset_grab(self);
            pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), self.milliseconds());
        }
        self.launches += 1;
        let number = self.launches;
        self.launcher = Some(Launcher {
            number,
            list,
            started: Instant::now(),
            window: None,
            line: Line::default(),
            shown: false,
            keys: Vec::new(),
        });
        let timer =
            self.events.insert_source(Timer::from_duration(PATIENCE), move |_, (), jamb| {
                let late = |launcher: &Launcher| launcher.number == number && !launcher.shown;
                if jamb.launcher.as_ref().is_some_and(late) {
                    tracing::warn!("The launcher did not appear");
                    jamb.close_launcher();
                }
                TimeoutAction::Drop
            });
        if let Err(error) = timer {
            tracing::error!("Could not start a timer: {error}");
        }
    }

    pub fn close_launcher(&mut self) {
        let Some(launcher) = self.launcher.take() else {
            return;
        };
        if let Some(window) = launcher.window {
            self.space.unmap_elem(&window);
            if let Some(toplevel) = window.toplevel() {
                toplevel.send_close();
            }
        }
        // The text for a launcher that never appeared must not reach the window below it.
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        for (code, state, time) in launcher.keys {
            self.key(code, state, time);
        }
        self.focus_keyboard();
        self.refresh_pointer();
        self.queue_draw();
    }

    /// Keeps a key for a launcher that is about to appear.
    pub fn keep_key(&mut self, code: Keycode, state: KeyState, time: u32) -> bool {
        let Some(launcher) = self.launcher.as_mut().filter(|launcher| !launcher.shown) else {
            return false;
        };
        launcher.keys.push((code, state, time));
        true
    }

    /// Takes a new window of a component that names itself as the launcher.
    pub fn adopt_launcher(&mut self, window: &Window) {
        window.override_z_index(LAYER);
        match &mut self.launcher {
            Some(launcher) if launcher.window.is_none() => launcher.window = Some(window.clone()),
            // The user has closed the launcher before its window came.
            _ => {
                if let Some(toplevel) = window.toplevel() {
                    toplevel.send_close();
                }
            }
        }
    }

    /// Handles a new frame. The result is false if the surface belongs to another window.
    pub fn commit_launcher(&mut self, surface: &WlSurface) -> bool {
        let Some(launcher) = self.launcher.as_mut().filter(|launcher| launcher.owns(surface))
        else {
            return false;
        };
        let Some(window) = &launcher.window else {
            return false;
        };
        window.on_commit();
        if let Some(toplevel) = window.toplevel()
            && !toplevel.is_initial_configure_sent()
        {
            // The launcher knows the size that its rows need.
            toplevel.send_configure();
            return true;
        }
        let size = window.geometry().size;
        let first = !launcher.shown && size.w > 0 && size.h > 0;
        launcher.shown |= first;
        let took = launcher.started.elapsed();
        self.place_launcher();
        if first {
            tracing::debug!("The launcher appeared after {} ms", took.as_millis());
            self.focus_keyboard();
            let keys = self.launcher.as_mut().map(|launcher| mem::take(&mut launcher.keys));
            for (code, state, time) in keys.into_iter().flatten() {
                self.key(code, state, time);
            }
        }
        true
    }

    /// Puts the launcher below the bar in the middle of the active output.
    pub fn place_launcher(&mut self) {
        let window = self.launcher.as_ref().and_then(Launcher::window).cloned();
        let (Some(window), Some(output)) = (window, self.desk.active_output()) else {
            return;
        };
        let x = output.rect.x + (output.rect.w - window.geometry().size.w) / 2;
        let y = output.rect.y + BAR_HEIGHT + GAP + LINE;
        self.space.map_element(window, (x, y), false);
        self.queue_draw();
    }
}
