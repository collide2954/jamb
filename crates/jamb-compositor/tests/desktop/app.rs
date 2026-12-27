//! An app with one window of one color.

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::desktop::{Color, Desktop};

const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The compositor requested this size, and the app has drawn it.
    Size(i32, i32),
    Close,
    Key(u32, bool),
    Button(u32, bool),
}

#[derive(Default)]
struct Globals {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    shell: Option<xdg_wm_base::XdgWmBase>,
}

struct Inner {
    globals: Globals,
    surface: Option<wl_surface::WlSurface>,
    color: Color,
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
        Self::connect(desktop, "wayland-1", title, color, size)
    }

    /// Opens a window through the socket for the components of Jamb.
    pub fn open_component(desktop: &Desktop, title: &str, color: Color) -> Self {
        Self::connect(desktop, "jamb-wayland-1/components", title, color, (100, 100))
    }

    fn connect(
        desktop: &Desktop,
        socket: &str,
        title: &str,
        color: Color,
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
            color,
            size,
            requested: (0, 0),
            events: Vec::new(),
        };
        queue.roundtrip(&mut inner).unwrap();

        let surface = inner.globals.compositor.as_ref().unwrap().create_surface(&handle, ());
        let shell = inner.globals.shell.as_ref().unwrap();
        let toplevel = shell.get_xdg_surface(&surface, &handle, ()).get_toplevel(&handle, ());
        toplevel.set_title(title.into());
        toplevel.set_app_id(format!("org.example.{title}"));
        surface.commit();
        inner.surface = Some(surface);
        let mut app = Self { connection, queue, inner, events: Vec::new() };
        app.wait(|event| matches!(event, Event::Size(..)));
        app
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
    fn draw(&mut self, handle: &QueueHandle<Self>) {
        let (width, height) = self.size;
        let [red, green, blue] = self.color;
        let row = [blue, green, red, 0xff].repeat(usize::try_from(width * height).unwrap());
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&row).unwrap();
        let length = i32::try_from(row.len()).unwrap();
        let pool = self.globals.shm.as_ref().unwrap().create_pool(file.as_fd(), length, handle, ());
        let format = wl_shm::Format::Argb8888;
        let buffer = pool.create_buffer(0, width, height, width * 4, format, handle, ());
        pool.destroy();
        let surface = self.surface.as_ref().unwrap();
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
        let wl_registry::Event::Global { name, interface, .. } = event else {
            return;
        };
        if interface == wl_compositor::WlCompositor::interface().name {
            inner.globals.compositor = Some(registry.bind(name, 4, handle, ()));
        } else if interface == wl_shm::WlShm::interface().name {
            inner.globals.shm = Some(registry.bind(name, 1, handle, ()));
        } else if interface == xdg_wm_base::XdgWmBase::interface().name {
            inner.globals.shell = Some(registry.bind(name, 1, handle, ()));
        } else if interface == wl_seat::WlSeat::interface().name {
            let seat: wl_seat::WlSeat = registry.bind(name, 1, handle, ());
            seat.get_keyboard(handle, ());
            seat.get_pointer(handle, ());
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

impl Dispatch<xdg_surface::XdgSurface, ()> for Inner {
    fn event(
        inner: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            if inner.requested != (0, 0) {
                inner.size = inner.requested;
            }
            inner.draw(handle);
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
        if let wl_keyboard::Event::Key { key, state, .. } = event {
            let pressed = state == WEnum::Value(wl_keyboard::KeyState::Pressed);
            inner.events.push(Event::Key(key, pressed));
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button { button, state, .. } = event {
            let pressed = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
            inner.events.push(Event::Button(button, pressed));
        }
    }
}

delegate_noop!(Inner: ignore wl_compositor::WlCompositor);
delegate_noop!(Inner: ignore wl_surface::WlSurface);
delegate_noop!(Inner: ignore wl_shm::WlShm);
delegate_noop!(Inner: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Inner: ignore wl_buffer::WlBuffer);
delegate_noop!(Inner: ignore wl_seat::WlSeat);
