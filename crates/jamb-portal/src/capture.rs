//! The pictures of a source from the compositor, with `ext-image-copy-capture`.

use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::FileExt;

use anyhow::{Context, Result, ensure};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::{
    self as toplevel, ExtForeignToplevelHandleV1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::{
    self as toplevels, ExtForeignToplevelListV1,
};
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_cursor_session_v1::{
    self as cursor_session, ExtImageCopyCaptureCursorSessionV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::{
    self as frame, ExtImageCopyCaptureFrameV1, FailureReason,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::{
    ExtImageCopyCaptureManagerV1, Options,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::{
    self as session, ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};

use crate::service::Cursor;
use crate::source::Source;

/// The bytes of a pixel in all formats of this program.
pub const PIXEL: i32 = 4;

/// The width and the height in pixels.
pub type Size = (i32, i32);

/// A part of a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Part {
    pub const fn whole((width, height): Size) -> Self {
        Self { x: 0, y: 0, width, height }
    }

    /// Returns the smallest part around both.
    pub fn with(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Self { x, y, width: right - x, height: bottom - y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The pictures have a new size, also for a request that waits.
    Resized(Size),
    /// The requested picture is in its buffer. This part differs from the last picture.
    Picture(Part),
    /// The compositor could not draw the requested picture.
    Failed,
    /// The place or the image of the cursor has changed.
    Cursor,
    /// The source does not exist any more, or the user does not share it any more.
    End,
}

/// The cursor beside the pictures.
#[derive(Clone, Debug, Default)]
pub struct Pointer {
    /// The place in the pixels of the picture, or nothing outside the source.
    pub place: Option<(i32, i32)>,
    /// The place in the image to which the cursor points.
    pub hotspot: (i32, i32),
    pub image: Option<Image>,
}

/// An image with blue, green, red and opacity of each pixel.
#[derive(Clone, Debug)]
pub struct Image {
    pub size: Size,
    pub pixels: Vec<u8>,
}

/// The two sessions of a capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Picture,
    Cursor,
}

#[derive(Debug)]
struct Screen {
    output: WlOutput,
    name: String,
    position: (i32, i32),
    size: (i32, i32),
}

#[derive(Debug, Default)]
struct Inner {
    screens: Vec<Screen>,
    /// The windows with their names in the protocol.
    windows: Vec<(ExtForeignToplevelHandleV1, String)>,
    picture: Announced,
    cursor: Announced,
    damage: Option<Part>,
    pointer: Pointer,
    events: VecDeque<Event>,
    /// The image of the cursor waits in its buffer.
    has_image: bool,
}

/// The size of the buffers for a session.
#[derive(Clone, Copy, Debug, Default)]
struct Announced {
    next: Size,
    size: Option<Size>,
}

#[derive(Debug)]
pub struct Capture {
    connection: Connection,
    queue: EventQueue<Inner>,
    inner: Inner,
    shm: WlShm,
    manager: ExtImageCopyCaptureManagerV1,
    source: ExtImageCaptureSourceV1,
    options: Options,
    session: ExtImageCopyCaptureSessionV1,
    request: Option<ExtImageCopyCaptureFrameV1>,
    cursor: Option<CursorCapture>,
    /// The place and the size of a screen in logical pixels.
    pub area: Option<((i32, i32), (i32, i32))>,
}

/// The capture of the cursor with its only buffer.
#[derive(Debug)]
struct CursorCapture {
    session: ExtImageCopyCaptureSessionV1,
    buffer: Option<(WlBuffer, File, Size)>,
    request: Option<ExtImageCopyCaptureFrameV1>,
}

impl Capture {
    /// Connects to the compositor, and waits for the size of the pictures.
    pub fn open(source: &Source, cursor: Cursor) -> Result<Self> {
        let connection =
            Connection::connect_to_env().context("Could not connect to the compositor")?;
        let (globals, mut queue) = registry_queue_init::<Inner>(&connection)?;
        let handle = queue.handle();
        let mut inner = Inner::default();
        let shm: WlShm = globals.bind(&handle, 1..=1, ())?;
        let manager = globals.bind(&handle, 1..=1, ())?;
        let _windows: ExtForeignToplevelListV1 = globals.bind(&handle, 1..=1, ())?;
        let screens: ZxdgOutputManagerV1 = globals.bind(&handle, 1..=3, ())?;
        for output in outputs(&globals, &handle) {
            screens.get_xdg_output(&output, &handle, output.clone());
            inner.screens.push(Screen {
                output,
                name: String::new(),
                position: (0, 0),
                size: (0, 0),
            });
        }
        // The names of the windows follow the windows.
        queue.roundtrip(&mut inner)?;
        queue.roundtrip(&mut inner)?;

        let mut area = None;
        let source = match source {
            Source::Screen(name) => {
                let mut screens = inner.screens.iter();
                let screen = screens.find(|screen| screen.name == *name);
                let screen = screen.with_context(|| format!("The screen {name} is off"))?;
                area = Some((screen.position, screen.size));
                let manager: ExtOutputImageCaptureSourceManagerV1 =
                    globals.bind(&handle, 1..=1, ())?;
                manager.create_source(&screen.output, &handle, ())
            }
            Source::Window(window) => {
                let mut windows = inner.windows.iter();
                let (toplevel, _) = windows
                    .find(|(_, name)| *name == window.handle)
                    .context("The window is closed")?;
                let manager: ExtForeignToplevelImageCaptureSourceManagerV1 =
                    globals.bind(&handle, 1..=1, ())?;
                manager.create_source(toplevel, &handle, ())
            }
        };
        let options =
            if cursor == Cursor::Embedded { Options::PaintCursors } else { Options::empty() };
        let manager: ExtImageCopyCaptureManagerV1 = manager;
        let session = manager.create_session(&source, options, &handle, Kind::Picture);
        let cursor = (cursor == Cursor::Beside)
            .then(|| -> Result<CursorCapture> {
                let seat: WlSeat = globals.bind(&handle, 1..=1, ())?;
                let pointer = seat.get_pointer(&handle, ());
                let cursor = manager.create_pointer_cursor_session(&source, &pointer, &handle, ());
                let session = cursor.get_capture_session(&handle, Kind::Cursor);
                Ok(CursorCapture { session, buffer: None, request: None })
            })
            .transpose()?;
        queue.roundtrip(&mut inner)?;
        ensure!(inner.picture.size.is_some(), "The compositor does not share this source");
        inner.events.clear();
        let mut capture = Self {
            connection,
            queue,
            inner,
            shm,
            manager,
            source,
            options,
            session,
            request: None,
            cursor,
            area,
        };
        capture.follow_cursor()?;
        Ok(capture)
    }

    pub fn size(&self) -> Size {
        self.inner.picture.size.unwrap_or_default()
    }

    /// The compositor has sent something when this file is ready.
    pub fn file(&self) -> BorrowedFd<'_> {
        self.connection.as_fd()
    }

    pub const fn pointer(&self) -> &Pointer {
        &self.inner.pointer
    }

    /// Returns true if the compositor writes a picture now, or as soon as the source changes.
    pub const fn is_waiting(&self) -> bool {
        self.request.is_some()
    }

    /// Returns a buffer of the compositor for the pictures of the present size in a file.
    pub fn buffer(&self, file: BorrowedFd<'_>, size: Size) -> WlBuffer {
        self.buffer_in(file, size, Format::Xrgb8888)
    }

    fn buffer_in(&self, file: BorrowedFd<'_>, (width, height): Size, format: Format) -> WlBuffer {
        let handle = self.queue.handle();
        let stride = width * PIXEL;
        let pool = self.shm.create_pool(file, stride * height, &handle, ());
        let buffer = pool.create_buffer(0, width, height, stride, format, &handle, ());
        pool.destroy();
        buffer
    }

    /// Requests the next picture. The buffer has the last one except for the outdated part.
    pub fn request(&mut self, buffer: &WlBuffer, outdated: Option<Part>) {
        self.cancel();
        let frame = self.session.create_frame(&self.queue.handle(), Kind::Picture);
        frame.attach_buffer(buffer);
        if let Some(part) = outdated {
            frame.damage_buffer(part.x, part.y, part.width, part.height);
        }
        frame.capture();
        self.request = Some(frame);
    }

    /// Takes a request back.
    pub fn cancel(&mut self) {
        if let Some(request) = self.request.take() {
            request.destroy();
        }
    }

    /// Lets the next request have a picture at once, also without a change of the source.
    pub fn restart(&mut self) {
        self.cancel();
        let handle = self.queue.handle();
        // The new session comes first, so that the mark in the bar does not disappear for a moment.
        let new = self.manager.create_session(&self.source, self.options, &handle, Kind::Picture);
        std::mem::replace(&mut self.session, new).destroy();
    }

    /// Reads what the compositor has sent, and returns the next event.
    pub fn next(&mut self) -> Result<Option<Event>> {
        loop {
            if let Some(event) = self.inner.events.pop_front() {
                if matches!(event, Event::Picture(_) | Event::Failed | Event::Resized(_)) {
                    self.cancel();
                }
                return Ok(Some(event));
            }
            if self.inner.has_image {
                self.inner.has_image = false;
                self.read_image()?;
                self.inner.events.push_back(Event::Cursor);
                continue;
            }
            self.follow_cursor()?;
            self.flush()?;
            if self.queue.dispatch_pending(&mut self.inner)? == 0 && !self.read()? {
                return Ok(None);
            }
        }
    }

    /// Sends all requests to the compositor.
    pub fn flush(&self) -> Result<()> {
        match self.connection.flush() {
            Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            result => result.context("The compositor has ended"),
        }
    }

    /// Reads from the connection without waiting. The result is false if it is empty.
    fn read(&self) -> Result<bool> {
        let Some(guard) = self.connection.prepare_read() else {
            return Ok(true);
        };
        match guard.read() {
            Ok(events) => Ok(events > 0),
            Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => Ok(false),
            Err(error) => Err(error).context("The compositor has ended"),
        }
    }

    /// Requests the next image of the cursor. The compositor answers when it has changed.
    fn follow_cursor(&mut self) -> Result<()> {
        let Some(size) = self.inner.cursor.size else {
            return Ok(());
        };
        let known = |cursor: &CursorCapture| cursor.buffer.as_ref().is_some_and(|it| it.2 == size);
        let Some(is_known) = self.cursor.as_ref().filter(|it| it.request.is_none()).map(known)
        else {
            return Ok(());
        };
        if !is_known {
            let file = memory(size)?;
            let buffer = self.buffer_in(file.as_fd(), size, Format::Argb8888);
            if let Some(cursor) = &mut self.cursor
                && let Some((old, ..)) = cursor.buffer.replace((buffer, file, size))
            {
                old.destroy();
            }
        }
        if let Some(cursor) = &mut self.cursor
            && let Some((buffer, ..)) = &cursor.buffer
        {
            let frame = cursor.session.create_frame(&self.queue.handle(), Kind::Cursor);
            frame.attach_buffer(buffer);
            frame.damage_buffer(0, 0, size.0, size.1);
            frame.capture();
            cursor.request = Some(frame);
        }
        Ok(())
    }

    fn read_image(&mut self) -> Result<()> {
        let Some(cursor) = &mut self.cursor else {
            return Ok(());
        };
        if let Some(request) = cursor.request.take() {
            request.destroy();
        }
        if let Some((_, file, size)) = &cursor.buffer {
            let mut pixels = vec![0; length(*size)?];
            file.read_exact_at(&mut pixels, 0)?;
            self.inner.pointer.image = Some(Image { size: *size, pixels });
        }
        Ok(())
    }
}

/// Returns the bytes of a picture.
pub fn length((width, height): Size) -> Result<usize> {
    let pixels = width.checked_mul(height).and_then(|pixels| pixels.checked_mul(PIXEL));
    let is_valid = width > 0 && height > 0;
    let bytes = pixels.filter(|_| is_valid).context("The size of the picture is not valid")?;
    Ok(usize::try_from(bytes)?)
}

/// Creates a file in memory for a picture.
pub fn memory(size: Size) -> Result<File> {
    let file = memfd_create("jamb-portal", MemfdFlags::CLOEXEC)?;
    ftruncate(&file, u64::try_from(length(size)?)?)?;
    Ok(file.into())
}

fn outputs(globals: &GlobalList, handle: &QueueHandle<Inner>) -> Vec<WlOutput> {
    let registry = globals.registry();
    let contents = globals.contents().clone_list();
    let outputs = contents.iter().filter(|global| global.interface == "wl_output");
    outputs.map(|global| registry.bind(global.name, global.version.min(4), handle, ())).collect()
}

impl Inner {
    fn announced(&mut self, kind: Kind) -> &mut Announced {
        match kind {
            Kind::Picture => &mut self.picture,
            Kind::Cursor => &mut self.cursor,
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, Kind> for Inner {
    fn event(
        inner: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: session::Event,
        kind: &Kind,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            session::Event::BufferSize { width, height } => {
                inner.announced(*kind).next = (width.cast_signed(), height.cast_signed());
            }
            session::Event::Done => {
                let announced = inner.announced(*kind);
                let size = announced.next;
                let changed = announced.size.replace(size) != Some(size);
                if changed && *kind == Kind::Picture {
                    inner.events.push_back(Event::Resized(size));
                }
            }
            session::Event::Stopped if *kind == Kind::Picture => {
                inner.events.push_back(Event::End);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, Kind> for Inner {
    fn event(
        inner: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: frame::Event,
        kind: &Kind,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match (event, kind) {
            (frame::Event::Damage { x, y, width, height }, Kind::Picture) => {
                let part = Part { x, y, width, height };
                inner.damage = Some(inner.damage.map_or(part, |other| other.with(part)));
            }
            (frame::Event::Ready, Kind::Picture) => {
                let whole = Part::whole(inner.picture.size.unwrap_or_default());
                let part = inner.damage.take().unwrap_or(whole);
                inner.events.push_back(Event::Picture(part));
            }
            (frame::Event::Ready, Kind::Cursor) => inner.has_image = true,
            // The new size comes in an event of its own.
            (frame::Event::Failed { reason }, Kind::Picture)
                if reason != WEnum::Value(FailureReason::BufferConstraints) =>
            {
                inner.events.push_back(Event::Failed);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &ExtImageCopyCaptureCursorSessionV1,
        event: cursor_session::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            cursor_session::Event::Position { x, y } => inner.pointer.place = Some((x, y)),
            cursor_session::Event::Leave => inner.pointer.place = None,
            cursor_session::Event::Hotspot { x, y } => {
                inner.pointer.hotspot = (x, y);
                return;
            }
            _ => return,
        }
        inner.events.push_back(Event::Cursor);
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Inner {
    fn event(
        inner: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: toplevels::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let toplevels::Event::Toplevel { toplevel } = event {
            inner.windows.push((toplevel, String::new()));
        }
    }

    event_created_child!(Inner, ExtForeignToplevelListV1, [
        toplevels::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Inner {
    fn event(
        inner: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let toplevel::Event::Identifier { identifier } = event
            && let Some(window) = inner.windows.iter_mut().find(|(other, _)| other == handle)
        {
            window.1 = identifier;
        }
    }
}

impl Dispatch<WlOutput, ()> for Inner {
    fn event(
        inner: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(screen) = inner.screens.iter_mut().find(|other| other.output == *output)
        {
            screen.name = name;
        }
    }
}

impl Dispatch<ZxdgOutputV1, WlOutput> for Inner {
    fn event(
        inner: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        output: &WlOutput,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(screen) = inner.screens.iter_mut().find(|other| other.output == *output) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => screen.position = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => screen.size = (width, height),
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Inner {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Inner: ignore WlShm);
delegate_noop!(Inner: ignore WlShmPool);
delegate_noop!(Inner: ignore WlBuffer);
delegate_noop!(Inner: ignore WlSeat);
delegate_noop!(Inner: ignore WlPointer);
delegate_noop!(Inner: ExtImageCaptureSourceV1);
delegate_noop!(Inner: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(Inner: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(Inner: ExtImageCopyCaptureManagerV1);
delegate_noop!(Inner: ZxdgOutputManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_parts_have_one_around_them() {
        let part = |x, y, width, height| Part { x, y, width, height };
        assert_eq!(part(10, 20, 5, 5).with(part(0, 30, 12, 4)), part(0, 20, 15, 14));
        assert_eq!(part(0, 0, 8, 8).with(part(2, 2, 2, 2)), Part::whole((8, 8)));
    }

    #[test]
    fn a_picture_has_a_valid_size() {
        assert_eq!(length((3, 2)).unwrap(), 24);
        assert_eq!(memory((3, 2)).unwrap().metadata().unwrap().len(), 24);
        for size in [(0, 0), (-1, 5), (-2, -2), (i32::MAX, 2)] {
            assert!(length(size).is_err(), "{size:?}");
        }
    }
}
