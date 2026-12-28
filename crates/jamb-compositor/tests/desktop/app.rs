//! An app with one window of one color.

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1;
use wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1;
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};

use jamb_control::LOCK;

use crate::desktop::{Color, Desktop};

const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The compositor requested this size, and the app has drawn it.
    Size(i32, i32),
    Close,
    /// The keyboard focus of the window changed.
    Focus(bool),
    /// The menu has a place, and the app has drawn it if it draws menus.
    Menu,
    Key(u32, bool),
    Button(u32, bool),
    /// The compositor wants the next frame.
    Frame,
    /// The pointer has entered the window, and shows the cursor of the app.
    Cursor,
    /// The number of monitors that the app knows has changed.
    Monitors(usize),
}

#[derive(Default)]
struct Globals {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    idle: Option<ZwpIdleInhibitManagerV1>,
    /// The names of the monitors in the registry.
    monitors: Vec<u32>,
}

/// The part of the app that a surface shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Window,
    Menu,
}

struct Menu {
    surface: wl_surface::WlSurface,
    shell_surface: xdg_surface::XdgSurface,
    popup: xdg_popup::XdgPopup,
    /// The color, or nothing for a menu that the app never draws.
    color: Option<Color>,
}

const MENU_SIZE: (i32, i32) = (100, 80);

/// The width and the height of the image of the cursor.
const CURSOR_SIZE: i32 = 16;

/// The distance from the corner of the image to the place at which the cursor points.
pub const HOTSPOT: i32 = 4;

/// The start of the name of each file with the content of a window.
pub const WINDOW_FILE: &str = "jamb-test-window-";

/// The name by which the compositor recognizes the launcher.
const LAUNCHER: &str = "jamb-launcher";

struct Inner {
    globals: Globals,
    surface: Option<wl_surface::WlSurface>,
    window: Option<xdg_surface::XdgSurface>,
    menu: Option<Menu>,
    /// The serial of the last pressed button.
    serial: u32,
    color: Color,
    /// The color of the cursor over the window, or nothing for the cursor of the theme.
    cursor: Option<Color>,
    /// The color of a border outside the frame of the window, as the shadow of a GTK app.
    shadow: Option<Color>,
    size: (i32, i32),
    requested: (i32, i32),
    events: Vec<Event>,
}

pub struct App {
    connection: Connection,
    queue: EventQueue<Inner>,
    inner: Inner,
    /// All events that a test has read.
    pub events: Vec<Event>,
}

impl App {
    pub fn open(desktop: &Desktop, title: &str, color: Color, size: (i32, i32)) -> Self {
        Self::connect(desktop, "wayland-1", title, color, None, size)
    }

    /// Opens a window that draws a shadow outside its frame.
    pub fn open_with_shadow(desktop: &Desktop, color: Color, shadow: Color) -> Self {
        Self::connect(desktop, "wayland-1", "Shadow", color, Some(shadow), (300, 200))
    }

    /// Opens a window through the socket for the components of Jamb.
    pub fn open_component(desktop: &Desktop, title: &str, color: Color) -> Self {
        Self::connect(desktop, "jamb-wayland-1/components", title, color, None, (100, 100))
    }

    /// Opens the window of the launcher.
    pub fn open_launcher(desktop: &Desktop, color: Color, size: (i32, i32)) -> Self {
        Self::connect(desktop, "jamb-wayland-1/components", LAUNCHER, color, None, size)
    }

    /// Opens a card or a panel by its app ID.
    pub fn open_part(desktop: &Desktop, name: &str, color: Color, size: (i32, i32)) -> Self {
        Self::connect(desktop, "jamb-wayland-1/components", name, color, None, size)
    }

    /// Opens the window of the lock screen for the only output.
    pub fn open_lock(desktop: &Desktop, color: Color) -> Self {
        Self::open_lock_on(desktop, "HEADLESS-1", color)
    }

    /// Opens the window of the lock screen for an output, which can be gone already.
    pub fn open_lock_on(desktop: &Desktop, output: &str, color: Color) -> Self {
        let title = format!("{LOCK} {output}");
        Self::connect(desktop, "jamb-wayland-1/components", &title, color, None, (100, 100))
    }

    fn connect(
        desktop: &Desktop,
        socket: &str,
        title: &str,
        color: Color,
        shadow: Option<Color>,
        size: (i32, i32),
    ) -> Self {
        let stream = UnixStream::connect(desktop.socket(socket)).unwrap();
        let connection = Connection::from_socket(stream).unwrap();
        let mut queue = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let mut inner = Inner {
            globals: Globals::default(),
            surface: None,
            window: None,
            menu: None,
            serial: 0,
            color,
            cursor: None,
            shadow,
            size,
            requested: (0, 0),
            events: Vec::new(),
        };
        queue.roundtrip(&mut inner).unwrap();
        // The monitors at the start are not a change.
        inner.events.clear();

        let surface = inner.globals.compositor.as_ref().unwrap().create_surface(&handle, ());
        let shell = inner.globals.shell.as_ref().unwrap();
        let window = shell.get_xdg_surface(&surface, &handle, Part::Window);
        let toplevel = window.get_toplevel(&handle, ());
        let (name, title) =
            title.split_once(' ').filter(|(name, _)| *name == LOCK).unwrap_or((title, title));
        toplevel.set_title(title.into());
        let example = format!("org.example.{name}");
        toplevel.set_app_id(if name.starts_with("jamb-") { name.into() } else { example });
        surface.commit();
        inner.surface = Some(surface);
        inner.window = Some(window);
        let mut app = Self { connection, queue, inner, events: Vec::new() };
        app.wait(|event| matches!(event, Event::Size(..) | Event::Close));
        app
    }

    /// Keeps the screen on while the window is visible, as an app with a video.
    pub fn keep_screen_on(&mut self) {
        let manager = self.inner.globals.idle.as_ref().unwrap();
        manager.create_inhibitor(self.inner.surface.as_ref().unwrap(), &self.queue.handle(), ());
        self.queue.roundtrip(&mut self.inner).unwrap();
    }

    /// Shows a square of this color as the cursor, as soon as the pointer enters the window.
    pub fn show_cursor(&mut self, color: Color) {
        self.inner.cursor = Some(color);
        self.wait(|event| *event == Event::Cursor);
    }

    /// Draws the window again in another color, and requests the time of the next frame.
    pub fn paint(&mut self, color: Color) {
        self.inner.color = color;
        let surface = self.inner.surface.clone().unwrap();
        surface.frame(&self.queue.handle(), ());
        self.inner.draw(&surface, self.inner.size, |_, _| color, &self.queue.handle());
        self.connection.flush().unwrap();
    }

    /// Returns the number by which the apps know the newest monitor.
    pub fn newest_monitor(&self) -> u32 {
        *self.inner.globals.monitors.last().unwrap()
    }

    /// Checks that the compositor has not ended the connection.
    pub fn connected(&mut self) {
        self.queue.roundtrip(&mut self.inner).unwrap();
    }

    /// Opens a menu at a place in the window with a grab, after a click.
    pub fn open_menu(&mut self, color: Option<Color>, x: i32, y: i32) {
        let handle = self.queue.handle();
        let globals = &self.inner.globals;
        let shell = globals.shell.as_ref().unwrap();
        let positioner = shell.create_positioner(&handle, ());
        positioner.set_size(MENU_SIZE.0, MENU_SIZE.1);
        positioner.set_anchor_rect(x, y, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::BottomRight);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        let slide = xdg_positioner::ConstraintAdjustment::SlideX
            | xdg_positioner::ConstraintAdjustment::SlideY;
        positioner.set_constraint_adjustment(slide);
        let surface = globals.compositor.as_ref().unwrap().create_surface(&handle, ());
        let shell_surface = shell.get_xdg_surface(&surface, &handle, Part::Menu);
        let popup = shell_surface.get_popup(self.inner.window.as_ref(), &positioner, &handle, ());
        popup.grab(globals.seat.as_ref().unwrap(), self.inner.serial);
        surface.commit();
        self.inner.menu = Some(Menu { surface, shell_surface, popup, color });
        self.wait(|event| *event == Event::Menu);
    }

    pub fn close_menu(&mut self) {
        let menu = self.inner.menu.take().unwrap();
        menu.popup.destroy();
        menu.shell_surface.destroy();
        menu.surface.destroy();
        self.connection.flush().unwrap();
    }

    /// Handles events until one of them is the expected one.
    pub fn wait(&mut self, expected: impl Fn(&Event) -> bool) {
        let start = Instant::now();
        loop {
            while !self.inner.events.is_empty() {
                let event = self.inner.events.remove(0);
                let found = expected(&event);
                self.events.push(event);
                if found {
                    return;
                }
            }
            assert!(start.elapsed() < PATIENCE, "The events are {:?}", self.events);
            self.queue.dispatch_pending(&mut self.inner).unwrap();
            self.connection.flush().unwrap();
            if let Some(guard) = self.connection.prepare_read() {
                let file = self.connection.as_fd();
                let timeout = Timespec { tv_sec: 0, tv_nsec: 50_000_000 };
                let ready = poll(&mut [PollFd::new(&file, PollFlags::IN)], Some(&timeout)).unwrap();
                if ready > 0 {
                    guard.read().unwrap();
                }
            }
            self.queue.dispatch_pending(&mut self.inner).unwrap();
            self.connection.flush().unwrap();
        }
    }
}

impl Inner {
    fn draw(
        &self,
        surface: &wl_surface::WlSurface,
        (width, height): (i32, i32),
        color_at: impl Fn(i32, i32) -> Color,
        handle: &QueueHandle<Self>,
    ) {
        let pixels: Vec<u8> = (0..width * height)
            .map(|index| color_at(index % width, index / width))
            .flat_map(|[red, green, blue]| [blue, green, red, 0xff])
            .collect();
        let mut file = tempfile::Builder::new().prefix(WINDOW_FILE).tempfile().unwrap();
        file.write_all(&pixels).unwrap();
        let length = i32::try_from(pixels.len()).unwrap();
        let pool = self.globals.shm.as_ref().unwrap().create_pool(file.as_fd(), length, handle, ());
        let format = wl_shm::Format::Argb8888;
        let buffer = pool.create_buffer(0, width, height, width * 4, format, handle, ());
        pool.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
    }
}

impl Dispatch<WlRegistry, ()> for Inner {
    fn event(
        inner: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let (name, interface) = match event {
            wl_registry::Event::Global { name, interface, .. } => (name, interface),
            wl_registry::Event::GlobalRemove { name } => {
                let known = inner.globals.monitors.len();
                inner.globals.monitors.retain(|monitor| *monitor != name);
                if inner.globals.monitors.len() != known {
                    inner.events.push(Event::Monitors(inner.globals.monitors.len()));
                }
                return;
            }
            _ => return,
        };
        if interface == wl_output::WlOutput::interface().name {
            inner.globals.monitors.push(name);
            inner.events.push(Event::Monitors(inner.globals.monitors.len()));
        } else if interface == wl_compositor::WlCompositor::interface().name {
            inner.globals.compositor = Some(registry.bind(name, 4, handle, ()));
        } else if interface == wl_shm::WlShm::interface().name {
            inner.globals.shm = Some(registry.bind(name, 1, handle, ()));
        } else if interface == xdg_wm_base::XdgWmBase::interface().name {
            inner.globals.shell = Some(registry.bind(name, 1, handle, ()));
        } else if interface == wl_seat::WlSeat::interface().name {
            let seat: wl_seat::WlSeat = registry.bind(name, 1, handle, ());
            seat.get_keyboard(handle, ());
            seat.get_pointer(handle, ());
            inner.globals.seat = Some(seat);
        } else if interface == ZwpIdleInhibitManagerV1::interface().name {
            inner.globals.idle = Some(registry.bind(name, 1, handle, ()));
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Inner {
    fn event(
        _: &mut Self,
        shell: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                inner.requested = (width, height);
            }
            xdg_toplevel::Event::Close => inner.events.push(Event::Close),
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, Part> for Inner {
    fn event(
        inner: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        part: &Part,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            if *part == Part::Menu {
                if let Some(Menu { surface, color: Some(color), .. }) = &inner.menu {
                    inner.draw(surface, MENU_SIZE, |_, _| *color, handle);
                }
                inner.events.push(Event::Menu);
                return;
            }
            if inner.requested != (0, 0) {
                inner.size = inner.requested;
            }
            let (width, height) = inner.size;
            let border = if inner.shadow.is_some() { 20 } else { 0 };
            surface.set_window_geometry(border, border, width, height);
            let color_at = |x: i32, y: i32| {
                let inside =
                    (border..border + width).contains(&x) && (border..border + height).contains(&y);
                inner.shadow.filter(|_| !inside).unwrap_or(inner.color)
            };
            let size = (width + 2 * border, height + 2 * border);
            inner.draw(inner.surface.as_ref().unwrap(), size, color_at, handle);
            inner.events.push(Event::Size(inner.size.0, inner.size.1));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key { key, state, .. } => {
                let pressed = state == WEnum::Value(wl_keyboard::KeyState::Pressed);
                inner.events.push(Event::Key(key, pressed));
            }
            wl_keyboard::Event::Enter { surface, .. }
                if inner.surface.as_ref() == Some(&surface) =>
            {
                inner.events.push(Event::Focus(true));
            }
            wl_keyboard::Event::Leave { surface, .. }
                if inner.surface.as_ref() == Some(&surface) =>
            {
                inner.events.push(Event::Focus(false));
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Inner {
    fn event(
        inner: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Button { serial, button, state, .. } => {
                let pressed = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                if pressed {
                    inner.serial = serial;
                }
                inner.events.push(Event::Button(button, pressed));
            }
            wl_pointer::Event::Enter { serial, .. } => {
                if let Some(color) = inner.cursor {
                    let compositor = inner.globals.compositor.as_ref().unwrap();
                    let surface = compositor.create_surface(handle, ());
                    pointer.set_cursor(serial, Some(&surface), HOTSPOT, HOTSPOT);
                    inner.draw(&surface, (CURSOR_SIZE, CURSOR_SIZE), |_, _| color, handle);
                    inner.events.push(Event::Cursor);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        inner.events.push(Event::Frame);
    }
}

delegate_noop!(Inner: ignore wl_compositor::WlCompositor);
delegate_noop!(Inner: ignore wl_surface::WlSurface);
delegate_noop!(Inner: ignore wl_shm::WlShm);
delegate_noop!(Inner: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Inner: ignore wl_buffer::WlBuffer);
delegate_noop!(Inner: ignore wl_seat::WlSeat);
delegate_noop!(Inner: ignore ZwpIdleInhibitManagerV1);
delegate_noop!(Inner: ignore ZwpIdleInhibitorV1);
delegate_noop!(Inner: ignore xdg_popup::XdgPopup);
delegate_noop!(Inner: ignore xdg_positioner::XdgPositioner);
