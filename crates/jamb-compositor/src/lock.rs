//! The locked session. While it lasts, only the lock screen is visible and receives input.
//!
//! The lock screen is a program of its own, which the compositor starts. The session opens only after this process has
//! written [`UNLOCK`] to its output. If it ends in any other way, the session stays locked and the program starts again.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdout, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use jamb_control::UNLOCK;
use smithay::desktop::Window;
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::calloop::channel::{self, Event, Sender};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Fullscreen;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};

use crate::session;
use crate::shell::{is_surface_of, title};
use crate::state::Jamb;

/// The layer above everything else.
const LAYER: u8 = 100;

/// The time in which the windows fade out or in.
const FADE: Duration = Duration::from_millis(200);

/// The time after which the lock screen starts again.
const PAUSE: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub struct Lock {
    /// The number of this lock screen. A message of an earlier one has no effect.
    number: u64,
    process: Option<u32>,
    windows: Vec<Window>,
    /// The start of the present fade, or nothing without motion.
    fade: Option<Instant>,
    /// The password was right, and the windows fade in again.
    opened: bool,
    pub since: Instant,
    /// The place of the pointer at the lock.
    pointer: Point<f64, Logical>,
    /// The outputs that show the lock screen and nothing else.
    shown: BTreeSet<String>,
}

impl Lock {
    /// Returns how much of the lock screen is visible, from 0 to 1.
    fn level(&self) -> f32 {
        let passed = self.fade.map_or(1.0, |start| {
            (start.elapsed().as_secs_f32() / FADE.as_secs_f32()).clamp(0.0, 1.0)
        });
        // The motion ends slowly.
        let eased = 1.0 - (1.0 - passed) * (1.0 - passed);
        if self.opened { 1.0 - eased } else { eased }
    }

    /// The pointer would only cover the clock until somebody moves it.
    pub fn hides_pointer(&self, at: Point<f64, Logical>) -> bool {
        !self.opened && self.pointer == at
    }

    pub fn is_fading(&self) -> bool {
        self.fade.is_some_and(|start| start.elapsed() < FADE)
    }

    pub fn has(&self, window: &Window) -> bool {
        self.windows.contains(window)
    }

    fn owns(&self, surface: &WlSurface) -> bool {
        self.windows.iter().any(|window| is_surface_of(window, surface))
    }

    /// Returns the window for an output if it has drawn something.
    fn window(&self, output: &str) -> Option<&Window> {
        let drawn = |window: &&Window| {
            let size = window.geometry().size;
            size.w > 0 && size.h > 0
        };
        self.windows.iter().filter(drawn).find(|window| title(window) == output)
    }
}

impl Jamb {
    /// Returns true until the user has given the right password.
    pub fn is_locked(&self) -> bool {
        self.lock.as_ref().is_some_and(|lock| !lock.opened)
    }

    /// Returns how much of the lock screen is visible, from 0 to 1.
    pub fn lock_level(&self) -> f32 {
        self.lock.as_ref().map_or(0.0, Lock::level)
    }

    /// Locks the session. Without a fade, the next frame shows nothing of it.
    pub fn lock(&mut self, fade: bool) {
        if let Some(lock) = self.lock.as_mut().filter(|lock| !lock.opened) {
            if !fade {
                lock.fade = None;
            }
            self.queue_draw();
            return;
        }
        if session::lock_screen(self).is_none() {
            // Nothing could unlock the session again.
            tracing::error!("The session stays open, because the lock screen is not installed");
            return;
        }
        self.remove_lock();
        self.lock = Some(Lock {
            number: 0,
            process: None,
            windows: Vec::new(),
            fade: (fade && self.settings.motion).then(Instant::now),
            opened: false,
            since: Instant::now(),
            pointer: self.pointer.current_location(),
            shown: BTreeSet::new(),
        });
        self.end_grabs();
        self.close_overlay();
        self.drag_icon = None;
        self.cursor = CursorImageStatus::default_named();
        self.start_lock_screen();
        self.report_lock();
        self.arrange();
    }

    /// Opens the session again.
    pub fn unlock(&mut self) {
        let Some(lock) = self.lock.as_mut().filter(|lock| !lock.opened) else {
            return;
        };
        lock.opened = true;
        lock.fade = self.settings.motion.then(Instant::now);
        lock.shown.clear();
        let time = if lock.fade.is_some() { FADE } else { Duration::ZERO };
        let number = lock.number;
        self.later(time, move |jamb| {
            if jamb.lock.as_ref().is_some_and(|lock| lock.opened && lock.number == number) {
                jamb.remove_lock();
                jamb.arrange();
            }
        });
        self.report_lock();
        self.arrange();
    }

    fn remove_lock(&mut self) {
        for window in self.lock.take().into_iter().flat_map(|lock| lock.windows) {
            self.space.unmap_elem(&window);
            if let Some(toplevel) = window.toplevel() {
                toplevel.send_close();
            }
        }
    }

    fn start_lock_screen(&mut self) {
        self.locks += 1;
        let number = self.locks;
        let Some(lock) = self.lock.as_mut().filter(|lock| !lock.opened) else {
            return;
        };
        lock.number = number;
        lock.process = None;
        let (sender, messages) = channel::channel();
        let source = self.events.insert_source(messages, move |event, (), jamb| {
            if jamb.lock.as_ref().is_none_or(|lock| lock.number != number) {
                return;
            }
            match event {
                Event::Msg(()) => jamb.unlock(),
                Event::Closed if jamb.is_locked() => {
                    tracing::warn!("The lock screen has ended, and starts again");
                    jamb.later(PAUSE, move |jamb| {
                        if jamb.lock.as_ref().is_some_and(|lock| lock.number == number) {
                            jamb.start_lock_screen();
                        }
                    });
                }
                Event::Closed => {}
            }
        });
        if let Err(error) = source {
            tracing::error!("Could not listen to the lock screen: {error}");
        }
        let Some(mut command) = session::lock_screen(self) else {
            return;
        };
        match command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn() {
            Ok(mut child) => {
                if let Some(lock) = &mut self.lock {
                    lock.process = Some(child.id());
                }
                let output = child.stdout.take();
                thread::spawn(move || follow(child, output, &sender));
            }
            Err(error) => tracing::error!("Could not start the lock screen: {error}"),
        }
    }

    /// Runs a function after some time.
    pub fn later(&self, time: Duration, run: impl FnOnce(&mut Self) + 'static) {
        let mut run = Some(run);
        let timer = self.events.insert_source(Timer::from_duration(time), move |_, (), jamb| {
            if let Some(run) = run.take() {
                run(jamb);
            }
            TimeoutAction::Drop
        });
        if let Err(error) = timer {
            tracing::error!("Could not start a timer: {error}");
        }
    }

    /// Takes a new window with the name of the lock screen. Only the process that the compositor has started can have it,
    /// so no other program can ask for the password in its place.
    pub fn adopt_lock_window(&mut self, window: &Window) {
        let process = window.toplevel().and_then(|toplevel| {
            let client = self.display.get_client(toplevel.wl_surface().id()).ok()?;
            client.get_credentials(&self.display).ok()
        });
        let headless = self.backend.is_headless();
        let started = |lock: &&mut Lock| {
            let process = process.and_then(|process| u32::try_from(process.pid).ok());
            !lock.opened && (headless || (process.is_some() && process == lock.process))
        };
        if let Some(lock) = self.lock.as_mut().filter(started) {
            window.override_z_index(LAYER);
            lock.windows.push(window.clone());
        } else {
            tracing::warn!("A program without a lock wanted to show a lock screen");
            if let Some(toplevel) = window.toplevel() {
                toplevel.send_close();
            }
        }
    }

    /// Handles a new frame. The result is false if the surface belongs to another window.
    pub fn commit_lock(&mut self, surface: &WlSurface) -> bool {
        let Some(lock) = self.lock.as_ref().filter(|lock| lock.owns(surface)) else {
            return false;
        };
        if let Some(window) = lock.windows.iter().find(|window| is_surface_of(window, surface)) {
            window.on_commit();
        }
        self.place_lock();
        self.focus_keyboard();
        true
    }

    /// Puts each window of the lock screen over its whole output.
    pub fn place_lock(&mut self) {
        let Some(lock) = &self.lock else {
            return;
        };
        for window in &lock.windows {
            let name = title(window);
            let Some(output) = self.desk.outputs().iter().find(|output| output.name == name) else {
                self.space.unmap_elem(window);
                continue;
            };
            let rect = output.rect;
            if let Some(toplevel) = window.toplevel() {
                toplevel.with_pending_state(|state| {
                    state.size = Some((rect.w, rect.h).into());
                    state.states.set(Fullscreen);
                });
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_pending_configure();
                } else {
                    toplevel.send_configure();
                }
            }
            self.space.map_element(window.clone(), (rect.x, rect.y), false);
        }
        self.queue_draw();
    }

    /// Forgets a window that its program has closed.
    pub fn close_lock_window(&mut self, surface: &WlSurface) {
        if let Some(lock) = &mut self.lock {
            for window in lock.windows.extract_if(.., |window| is_surface_of(window, surface)) {
                self.space.unmap_elem(&window);
            }
        }
    }

    /// Returns the window of the lock screen that receives the keys.
    pub fn lock_focus(&self) -> Option<&Window> {
        let lock = self.lock.as_ref()?;
        let active = self.desk.active_output().and_then(|output| lock.window(&output.name));
        active.or_else(|| self.desk.outputs().iter().find_map(|output| lock.window(&output.name)))
    }

    /// Remembers that the present frame of an output shows only the lock screen.
    pub fn note_locked_frame(&mut self, output: &Output) {
        let covers = self.is_locked() && self.lock_level() >= 1.0;
        if covers
            && self.lock_window(output).is_some()
            && let Some(lock) = &mut self.lock
        {
            lock.shown.insert(output.name());
        }
    }

    pub fn shows_lock_everywhere(&self) -> bool {
        let shows = |lock: &Lock| {
            self.desk.outputs().iter().all(|output| lock.shown.contains(&output.name))
        };
        self.lock.as_ref().is_some_and(shows)
    }

    /// Returns the window of the lock screen on an output.
    pub fn lock_window(&self, output: &Output) -> Option<Window> {
        self.lock.as_ref()?.window(&output.name()).cloned()
    }
}

/// Reports each request to unlock, and with the end of the sender also the end of the process.
fn follow(mut child: Child, output: Option<ChildStdout>, sender: &Sender<()>) {
    let lines = output.into_iter().flat_map(|output| BufReader::new(output).lines());
    for line in lines.map_while(Result::ok) {
        if line == UNLOCK {
            let _ = sender.send(());
        }
    }
    if let Err(error) = child.wait() {
        tracing::warn!("Could not wait for the lock screen: {error}");
    }
}
