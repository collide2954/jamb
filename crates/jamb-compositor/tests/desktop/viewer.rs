//! A component that captures a screen or a window.

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::{wl_buffer, wl_output, wl_pointer, wl_seat, wl_shm, wl_shm_pool};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::{
    self, ExtForeignToplevelHandleV1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::{
    self, ExtForeignToplevelListV1,
};
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_cursor_session_v1::{
    self, ExtImageCopyCaptureCursorSessionV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1, FailureReason,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::{
    ExtImageCopyCaptureManagerV1, Options,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};

use crate::desktop::{Color, Desktop};

const PATIENCE: Duration = Duration::from_secs(20);

/// The time in which a picture would come if the source had changed.
const PAUSE: Duration = Duration::from_millis(400);

#[derive(Default)]
struct Inner {
    /// The names of all globals.
    globals: Vec<String>,
    shm: Option<wl_shm::WlShm>,
    output: Option<wl_output::WlOutput>,
    pointer: Option<wl_pointer::WlPointer>,
    screens: Option<ExtOutputImageCaptureSourceManagerV1>,
    windows: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    manager: Option<ExtImageCopyCaptureManagerV1>,
    toplevels: Vec<(ExtForeignToplevelHandleV1, String)>,

    size: (i32, i32),
    format: Option<wl_shm::Format>,
    ready: bool,
    failed: Option<FailureReason>,
    damage: Option<(i32, i32, i32, i32)>,
    stopped: bool,
    /// The place of the pointer in the source, or nothing if it is outside.
    pointer_at: Option<(i32, i32)>,
    hotspot: Option<(i32, i32)>,
}

pub struct Viewer {
    connection: Connection,
    queue: EventQueue<Inner>,
    inner: Inner,
    session: Option<ExtImageCopyCaptureSessionV1>,
    request: Option<(ExtImageCopyCaptureFrameV1, File)>,
}

/// The pixels of a picture and the part of it that has changed.
pub struct Capture {
    pub size: (i32, i32),
    pub damage: (i32, i32, i32, i32),
    pixels: Vec<u8>,
}

impl Capture {
    pub fn pixel(&self, x: i32, y: i32) -> Color {
        let start = usize::try_from((y * self.size.0 + x) * 4).unwrap();
        let [blue, green, red, _] = self.pixels[start..start + 4].try_into().unwrap();
        [red, green, blue]
    }

    /// Returns the smallest rectangle with all pixels of a color, as x, y, width and height.
    pub fn area_of(&self, color: Color) -> Option<(i32, i32, i32, i32)> {
        let (width, height) = self.size;
        let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        let found: Vec<_> = places.filter(|(x, y)| self.pixel(*x, *y) == color).collect();
        let (left, right) =
            (found.iter().map(|at| at.0).min()?, found.iter().map(|at| at.0).max()?);
        let (top, bottom) =
            (found.iter().map(|at| at.1).min()?, found.iter().map(|at| at.1).max()?);
        Some((left, top, right - left + 1, bottom - top + 1))
    }
}

impl Viewer {
    pub fn connect(desktop: &Desktop, socket: &str) -> Self {
        let stream = UnixStream::connect(desktop.socket(socket)).unwrap();
        let connection = Connection::from_socket(stream).unwrap();
        let mut queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let mut inner = Inner::default();
        for _ in 0..3 {
            queue.roundtrip(&mut inner).unwrap();
        }
        Self { connection, queue, inner, session: None, request: None }
    }

    /// Returns true if the compositor offers a global with this start of its name.
    pub fn sees(&self, name: &str) -> bool {
        self.inner.globals.iter().any(|global| global.starts_with(name))
    }

    fn screen_source(&self) -> ExtImageCaptureSourceV1 {
        let (screens, output) = (self.inner.screens.as_ref(), self.inner.output.as_ref());
        screens.unwrap().create_source(output.unwrap(), &self.queue.handle(), ())
    }

    fn window_source(&self, title: &str) -> ExtImageCaptureSourceV1 {
        let mut toplevels = self.inner.toplevels.iter();
        let (toplevel, _) = toplevels.find(|(_, name)| name == title).unwrap();
        let windows = self.inner.windows.as_ref().unwrap();
        windows.create_source(toplevel, &self.queue.handle(), ())
    }

    pub fn screen(desktop: &Desktop, pointer: bool) -> Self {
        let mut viewer = Self::connect(desktop, "jamb-wayland-1/components");
        let source = viewer.screen_source();
        viewer.open(&source, pointer);
        viewer
    }

    pub fn window(desktop: &Desktop, title: &str, pointer: bool) -> Self {
        let mut viewer = Self::connect(desktop, "jamb-wayland-1/components");
        let source = viewer.window_source(title);
        viewer.open(&source, pointer);
        viewer
    }

    fn open(&mut self, source: &ExtImageCaptureSourceV1, pointer: bool) {
        let options = if pointer { Options::PaintCursors } else { Options::empty() };
        let manager = self.inner.manager.as_ref().unwrap();
        self.session = Some(manager.create_session(source, options, &self.queue.handle(), ()));
        self.queue.roundtrip(&mut self.inner).unwrap();
    }

    /// Follows the cursor over a window, with the image of the cursor as the picture.
    pub fn cursor(desktop: &Desktop, title: &str) -> Self {
        let mut viewer = Self::connect(desktop, "jamb-wayland-1/components");
        let source = viewer.window_source(title);
        let manager = viewer.inner.manager.as_ref().unwrap();
        let pointer = viewer.inner.pointer.as_ref().unwrap();
        let handle = viewer.queue.handle();
        let cursor = manager.create_pointer_cursor_session(&source, pointer, &handle, ());
        viewer.session = Some(cursor.get_capture_session(&handle, ()));
        viewer.queue.roundtrip(&mut viewer.inner).unwrap();
        viewer
    }

    pub fn size(&self) -> (i32, i32) {
        self.inner.size
    }

    pub fn hotspot(&self) -> Option<(i32, i32)> {
        self.inner.hotspot
    }

    /// Requests a picture into a new buffer.
    pub fn request(&mut self) {
        let handle = self.queue.handle();
        let (width, height) = self.inner.size;
        let file = tempfile::tempfile().unwrap();
        file.set_len(u64::try_from(width * height * 4).unwrap()).unwrap();
        let shm = self.inner.shm.as_ref().unwrap();
        let pool = shm.create_pool(file.as_fd(), width * height * 4, &handle, ());
        let format = self.inner.format.unwrap();
        let buffer = pool.create_buffer(0, width, height, width * 4, format, &handle, ());
        let frame = self.session.as_ref().unwrap().create_frame(&handle, ());
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, width, height);
        frame.capture();
        self.inner.ready = false;
        self.inner.failed = None;
        self.request = Some((frame, file));
        self.connection.flush().unwrap();
    }

    /// Returns the requested picture, or nothing without a change of the source.
    pub fn result(&mut self, patience: Duration) -> Option<Capture> {
        self.wait_for(patience, |inner| inner.ready).then(|| {
            let (frame, file) = self.request.take().unwrap();
            frame.destroy();
            let size = self.inner.size;
            let mut pixels = vec![0; usize::try_from(size.0 * size.1 * 4).unwrap()];
            file.read_exact_at(&mut pixels, 0).unwrap();
            Capture { size, damage: self.inner.damage.unwrap(), pixels }
        })
    }

    pub fn picture(&mut self) -> Capture {
        self.request();
        self.result(PATIENCE).unwrap()
    }

    /// Checks that a new request waits.
    pub fn nothing_changes(&mut self) {
        self.request();
        let changed = self.result(PAUSE).map(|capture| capture.damage);
        assert_eq!(changed, None);
    }

    /// Waits until the compositor refuses the request, and returns the reason.
    pub fn refusal(&mut self) -> FailureReason {
        assert!(self.wait_for(PATIENCE, |inner| inner.failed.is_some()));
        self.request.take().unwrap().0.destroy();
        self.inner.failed.take().unwrap()
    }

    pub fn wait_for_end(&mut self) {
        assert!(self.wait_for(PATIENCE, |inner| inner.stopped));
    }

    pub fn wait_for_pointer(&mut self, at: Option<(i32, i32)>) {
        let found = self.wait_for(PATIENCE, |inner| inner.pointer_at == at);
        assert!(found, "The pointer is at {:?}", self.inner.pointer_at);
    }

    /// Ends the capture, but keeps the connection.
    pub fn end(&mut self) {
        self.session.take().unwrap().destroy();
        self.queue.roundtrip(&mut self.inner).unwrap();
    }

    fn wait_for(&mut self, patience: Duration, expected: impl Fn(&Inner) -> bool) -> bool {
        let start = Instant::now();
        loop {
            self.queue.dispatch_pending(&mut self.inner).unwrap();
            if expected(&self.inner) {
                return true;
            }
            if start.elapsed() > patience {
                return false;
            }
            self.connection.flush().unwrap();
            if let Some(guard) = self.connection.prepare_read() {
                let file = self.connection.as_fd();
                let timeout = Timespec { tv_sec: 0, tv_nsec: 20_000_000 };
                let ready = poll(&mut [PollFd::new(&file, PollFlags::IN)], Some(&timeout)).unwrap();
                if ready > 0 {
                    guard.read().unwrap();
                }
            }
        }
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
        match interface.as_str() {
            "wl_shm" => inner.shm = Some(registry.bind(name, 1, handle, ())),
            "wl_output" => inner.output = Some(registry.bind(name, 1, handle, ())),
            "wl_seat" => {
                let seat: wl_seat::WlSeat = registry.bind(name, 1, handle, ());
                inner.pointer = Some(seat.get_pointer(handle, ()));
            }
            "ext_output_image_capture_source_manager_v1" => {
                inner.screens = Some(registry.bind(name, 1, handle, ()));
            }
            "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                inner.windows = Some(registry.bind(name, 1, handle, ()));
            }
            "ext_image_copy_capture_manager_v1" => {
                inner.manager = Some(registry.bind(name, 1, handle, ()));
            }
            "ext_foreign_toplevel_list_v1" => {
                registry.bind::<ExtForeignToplevelListV1, _, _>(name, 1, handle, ());
            }
            _ => {}
        }
        inner.globals.push(interface);
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            inner.toplevels.push((toplevel, String::new()));
        }
    }

    event_created_child!(Inner, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Inner {
    fn event(
        inner: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_handle_v1::Event::Title { title } = event {
            let mut toplevels = inner.toplevels.iter_mut();
            toplevels.find(|(other, _)| other == handle).unwrap().1 = title;
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                inner.size = (width.cast_signed(), height.cast_signed());
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                inner.format = format.into_result().ok();
            }
            ext_image_copy_capture_session_v1::Event::Stopped => inner.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Damage { x, y, width, height } => {
                inner.damage = Some((x, y, width, height));
            }
            ext_image_copy_capture_frame_v1::Event::Ready => inner.ready = true,
            ext_image_copy_capture_frame_v1::Event::Failed { reason: WEnum::Value(reason) } => {
                inner.failed = Some(reason);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &ExtImageCopyCaptureCursorSessionV1,
        event: ext_image_copy_capture_cursor_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_cursor_session_v1::Event::Position { x, y } => {
                inner.pointer_at = Some((x, y));
            }
            ext_image_copy_capture_cursor_session_v1::Event::Leave => inner.pointer_at = None,
            ext_image_copy_capture_cursor_session_v1::Event::Hotspot { x, y } => {
                inner.hotspot = Some((x, y));
            }
            _ => {}
        }
    }
}

delegate_noop!(Inner: ignore wl_shm::WlShm);
delegate_noop!(Inner: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Inner: ignore wl_buffer::WlBuffer);
delegate_noop!(Inner: ignore wl_output::WlOutput);
delegate_noop!(Inner: ignore wl_seat::WlSeat);
delegate_noop!(Inner: ignore wl_pointer::WlPointer);
delegate_noop!(Inner: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(Inner: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(Inner: ExtImageCopyCaptureManagerV1);
delegate_noop!(Inner: ExtImageCaptureSourceV1);
