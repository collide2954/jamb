//! An X11 app with one window and one menu.

use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, CreateWindowAux, EventMask, GrabMode, GrabStatus, PropMode, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_FROM_PARENT, CURRENT_TIME, NONE};

use crate::desktop::{Color, Desktop, PATIENCE};

/// The number that the X server adds to the code of a key.
const FIRST_KEY: u32 = 8;

pub struct Old {
    connection: RustConnection,
    root: Window,
    window: Window,
}

impl Old {
    pub fn open(desktop: &Desktop, name: &str, color: Color, size: (u16, u16)) -> Self {
        let display = desktop.display();
        let start = Instant::now();
        // The compositor refuses an app that connects during a crash of the X server.
        let (connection, screen) = loop {
            match RustConnection::connect(Some(&display)) {
                Ok(connected) => break connected,
                Err(error) => assert!(start.elapsed() < PATIENCE, "{error}"),
            }
            thread::sleep(Duration::from_millis(5));
        };
        let root = connection.setup().roots[screen].root;
        let mut old = Self { connection, root, window: 0 };
        old.window = old.create((0, 0), size, color, false);
        old.connection
            .change_property8(
                PropMode::REPLACE,
                old.window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                name.as_bytes(),
            )
            .unwrap();
        old.connection
            .change_property8(
                PropMode::REPLACE,
                old.window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                format!("{name}\0{name}\0").as_bytes(),
            )
            .unwrap();
        old.show(old.window);
        old
    }

    /// Opens a menu at a place in the window, and receives all clicks from now on.
    pub fn open_menu(&self, place: (i16, i16), size: (u16, u16), color: Color) -> Window {
        let menu = self.create(place, size, color, true);
        let kind = self.atom("_NET_WM_WINDOW_TYPE");
        let value = [self.atom("_NET_WM_WINDOW_TYPE_POPUP_MENU")];
        self.connection
            .change_property32(PropMode::REPLACE, menu, kind, AtomEnum::ATOM, &value)
            .unwrap();
        self.show(menu);
        let start = Instant::now();
        while !self.grab() {
            assert!(start.elapsed() < PATIENCE, "The app could not grab the pointer");
            thread::sleep(Duration::from_millis(5));
        }
        menu
    }

    fn grab(&self) -> bool {
        let events = EventMask::BUTTON_PRESS;
        let mode = GrabMode::ASYNC;
        let window = self.window;
        let request = self.connection.grab_pointer(
            false,
            window,
            events,
            mode,
            mode,
            NONE,
            NONE,
            CURRENT_TIME,
        );
        request.unwrap().reply().unwrap().status == GrabStatus::SUCCESS
    }

    pub fn close_menu(&self, menu: Window) {
        self.connection.ungrab_pointer(CURRENT_TIME).unwrap();
        self.connection.destroy_window(menu).unwrap();
        self.connection.flush().unwrap();
    }

    /// Waits for the press of a key, and returns the code that the compositor has sent.
    pub fn key(&self) -> u32 {
        self.wait(|event| match event {
            Event::KeyPress(press) => Some(u32::from(press.detail) - FIRST_KEY),
            _ => None,
        })
    }

    /// Waits for a click, and returns its place in the window.
    pub fn click(&self) -> (i16, i16) {
        self.wait(|event| match event {
            Event::ButtonPress(press) => Some((press.event_x, press.event_y)),
            _ => None,
        })
    }

    fn wait<T>(&self, read: impl Fn(Event) -> Option<T>) -> T {
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            if let Some(found) = self.connection.poll_for_event().unwrap().and_then(&read) {
                return found;
            }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("The X server sent no such event");
    }

    fn create(
        &self,
        (x, y): (i16, i16),
        (width, height): (u16, u16),
        [red, green, blue]: Color,
        is_menu: bool,
    ) -> Window {
        let window = self.connection.generate_id().unwrap();
        let events = EventMask::KEY_PRESS | EventMask::BUTTON_PRESS;
        let options = CreateWindowAux::new()
            .background_pixel(u32::from_be_bytes([0, red, green, blue]))
            .override_redirect(u32::from(is_menu))
            .event_mask(events);
        let (depth, class) = (0, WindowClass::INPUT_OUTPUT);
        self.connection
            .create_window(
                depth,
                window,
                self.root,
                x,
                y,
                width,
                height,
                0,
                class,
                COPY_FROM_PARENT,
                &options,
            )
            .unwrap();
        window
    }

    fn show(&self, window: Window) {
        self.connection.map_window(window).unwrap();
        self.connection.flush().unwrap();
    }

    fn atom(&self, name: &str) -> u32 {
        self.connection.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
    }
}
