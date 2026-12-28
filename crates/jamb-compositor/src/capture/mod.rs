//! Pictures of a screen or of a window for another component, such as the one that shares them with an app.
//!
//! A component opens a session for a source and requests one picture after the other. Each request waits until the
//! source has changed, so a still window costs nothing. The pointer can be part of the picture, or have a session of its
//! own.

mod protocol;

use std::{mem, ptr};

use anyhow::{Context, Result, ensure};
use jamb_control::Sharing;
use jamb_desk::WindowId;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::{Bind, Color32F, ExportMem, Offscreen};
use smithay::desktop::Window;
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_cursor_session_v1::ExtImageCopyCaptureCursorSessionV1;
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::{
    ExtImageCopyCaptureFrameV1, FailureReason,
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Size, Transform};
use smithay::wayland::foreign_toplevel_list::ForeignToplevelListState;
use smithay::wayland::shm::with_buffer_contents_mut;

use crate::render::{Element, whole};
use crate::state::Jamb;

/// The width and the height of the picture of a cursor in logical pixels. A larger cursor is cut.
const CURSOR_SIZE: i32 = 64;

/// The bytes of a pixel in the formats [`Format::Xrgb8888`] and [`Format::Argb8888`].
const PIXEL: i32 = 4;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Screen(Output),
    Window(WindowId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The source, and the pointer above it if the component wants it there.
    Whole { pointer: bool },
    /// The image of the cursor alone.
    Cursor,
}

#[derive(Debug)]
pub struct Captures {
    pub windows: ForeignToplevelListState,
    sessions: Vec<Session>,
    followers: Vec<Follower>,
}

/// The pictures of one source for one component.
#[derive(Debug)]
struct Session {
    object: ExtImageCopyCaptureSessionV1,
    source: Source,
    part: Part,
    /// The size that the component knows.
    size: Size<i32, Physical>,
    canvas: Option<Canvas>,
    frame: Option<Frame>,
    /// The desktop has changed since the last picture, maybe outside the source.
    changed: bool,
}

/// The last picture, on which the next one draws only the changes.
#[derive(Debug)]
struct Canvas {
    texture: GlesTexture,
    damage: OutputDamageTracker,
    is_new: bool,
}

/// A request for a picture.
#[derive(Debug)]
struct Frame {
    object: ExtImageCopyCaptureFrameV1,
    buffer: Option<WlBuffer>,
    /// The part of the buffer that the component wants to have again.
    outdated: Option<Rectangle<i32, Buffer>>,
    waits: bool,
}

/// A component that follows the pointer over a source.
#[derive(Debug)]
struct Follower {
    object: ExtImageCopyCaptureCursorSessionV1,
    source: Source,
    session: Option<ExtImageCopyCaptureSessionV1>,
    /// The last place of the pointer in the pixels of the source, or nothing if it is outside.
    place: Option<Point<i32, Physical>>,
    hotspot: Option<Point<i32, Physical>>,
}

impl Captures {
    pub fn new(display: &DisplayHandle) -> Self {
        protocol::offer(display);
        let windows = ForeignToplevelListState::new_with_filter::<Jamb>(display, |client| {
            protocol::is_component(client)
        });
        Self { windows, sessions: Vec::new(), followers: Vec::new() }
    }

    /// Returns the most that any program sees. The cursor alone does not count.
    pub fn sharing(&self) -> Option<Sharing> {
        let pictures = self.sessions.iter().filter(|session| session.part != Part::Cursor);
        let kinds = pictures.map(|session| match session.source {
            Source::Screen(_) => Sharing::Screen,
            Source::Window(_) => Sharing::Windows,
        });
        kinds.max()
    }
}

impl Session {
    /// Reports to the component which buffers it has to use from now on. A waiting request has an older one.
    fn announce(&mut self, size: Size<i32, Physical>) {
        self.size = size;
        self.canvas = None;
        self.changed = true;
        self.object.buffer_size(size.w.unsigned_abs(), size.h.unsigned_abs());
        self.object.shm_format(self.format());
        self.object.done();
        self.fail(FailureReason::BufferConstraints);
    }

    const fn format(&self) -> Format {
        match self.part {
            Part::Whole { .. } => Format::Xrgb8888,
            Part::Cursor => Format::Argb8888,
        }
    }

    fn is_waiting(&self) -> bool {
        self.frame.as_ref().is_some_and(|frame| frame.waits)
    }

    /// Ends a waiting request without a picture.
    fn fail(&mut self, reason: FailureReason) {
        if let Some(frame) = self.frame.take_if(|frame| frame.waits) {
            frame.object.failed(reason);
        }
    }

    fn stop(mut self) {
        self.fail(FailureReason::Stopped);
        self.object.stopped();
    }
}

impl Jamb {
    /// Draws the pictures for which the components wait. This follows each new frame of an output.
    pub fn capture(&mut self, output: &Output) {
        self.move_followers();
        let mut sessions = mem::take(&mut self.captures.sessions);
        for session in &mut sessions {
            if !self.follows(&session.source, output) {
                continue;
            }
            session.changed = true;
            // A source without a size ends soon.
            let Some(size) = self.size_of(&session.source, session.part) else {
                continue;
            };
            if size != session.size {
                session.announce(size);
            } else if session.is_waiting()
                && let Err(error) = self.answer(session)
            {
                tracing::warn!("Could not capture a picture: {error:#}");
                session.canvas = None;
                session.fail(FailureReason::Unknown);
            }
        }
        self.captures.sessions = sessions;
    }

    /// Returns true if the pictures of a source follow the frames of this output. A window on no screen follows each of
    /// them.
    fn follows(&self, source: &Source, output: &Output) -> bool {
        match source {
            Source::Screen(other) => other == output,
            Source::Window(id) => self.windows.get(id).is_some_and(|opened| {
                let outputs = self.space.outputs_for_element(&opened.window);
                outputs.is_empty() || outputs.contains(output)
            }),
        }
    }

    /// Returns the size of a picture, or nothing if its source does not exist any more.
    fn size_of(&self, source: &Source, part: Part) -> Option<Size<i32, Physical>> {
        let scale = self.settings.scale;
        let size = match source {
            Source::Screen(output) => {
                self.space.output_geometry(output)?;
                output.current_mode()?.size
            }
            Source::Window(id) => {
                let size = self.windows.get(id)?.window.geometry().size;
                size.to_f64().to_physical(scale).to_i32_round()
            }
        };
        let cursor = CURSOR_SIZE * whole(scale);
        Some(if part == Part::Cursor { (cursor, cursor).into() } else { size })
    }

    /// Returns the place of the pointer in a source, or nothing if the pictures of the source do not show it.
    fn pointer_in(&self, source: &Source) -> Option<Point<f64, Logical>> {
        if self.lock.is_some() || self.cursor == CursorImageStatus::Hidden {
            return None;
        }
        let at = self.pointer.current_location();
        let origin = match source {
            Source::Screen(output) => {
                let area = self.space.output_geometry(output)?;
                area.to_f64().contains(at).then_some(area.loc)?
            }
            Source::Window(id) => {
                let window = &self.windows.get(id)?.window;
                let (visible, _) = self.space.element_under(at)?;
                (visible == window).then(|| self.space.element_location(window))??
            }
        };
        Some(at - origin.to_f64())
    }

    /// Reports the present place of the pointer to the components.
    fn move_followers(&mut self) {
        let mut followers = mem::take(&mut self.captures.followers);
        for follower in &mut followers {
            let place = self.pointer_in(&follower.source);
            let place = place.map(|at| at.to_physical(self.settings.scale).to_i32_round());
            if place == follower.place {
                continue;
            }
            match place {
                Some(at) => {
                    if follower.place.is_none() {
                        follower.object.enter();
                    }
                    follower.object.position(at.x, at.y);
                }
                None => follower.object.leave(),
            }
            follower.place = place;
        }
        self.captures.followers = followers;
    }

    /// Returns the elements of a picture and the color behind them.
    fn elements_of(&mut self, session: &Session) -> (Vec<Element>, Color32F) {
        let pointer = self.pointer_in(&session.source);
        let above = pointer.filter(|_| session.part == Part::Whole { pointer: true });
        // The other side of a call sees nothing of a locked session, and also nothing of its lock screen.
        let hidden = self.lock.is_some();
        match (&session.source, session.part) {
            (_, Part::Cursor) => {
                if pointer.is_none() {
                    return (Vec::new(), Color32F::TRANSPARENT);
                }
                let (elements, hotspot) = self.cursor_elements();
                self.report_hotspot(&session.object, hotspot);
                (elements, Color32F::TRANSPARENT)
            }
            (Source::Screen(output), _) => {
                let Some((backend, mut scene)) = self.scene(output) else {
                    return (Vec::new(), Color32F::BLACK);
                };
                scene.darkness = 0.0;
                scene.pointer = scene.pointer.filter(|_| above.is_some());
                let elements = if hidden { Vec::new() } else { scene.elements(backend.renderer()) };
                (elements, scene.clear())
            }
            (Source::Window(id), _) => {
                let elements = if hidden {
                    Vec::new()
                } else {
                    self.window_elements(*id, session.size, above)
                };
                (elements, Color32F::BLACK)
            }
        }
    }

    fn report_hotspot(
        &mut self,
        session: &ExtImageCopyCaptureSessionV1,
        hotspot: Point<i32, Physical>,
    ) {
        let mut followers = self.captures.followers.iter_mut();
        let follower = followers.find(|follower| follower.session.as_ref() == Some(session));
        if let Some(follower) = follower.filter(|follower| follower.hotspot != Some(hotspot)) {
            follower.hotspot = Some(hotspot);
            follower.object.hotspot(hotspot.x, hotspot.y);
        }
    }

    /// Draws a picture into the buffer of a request, if it differs from the last one.
    fn answer(&mut self, session: &mut Session) -> Result<()> {
        let (size, format) = (session.size, session.format());
        let whole = Rectangle::from_size(size);
        let (elements, clear) = self.elements_of(session);
        let renderer = self.backend.renderer();
        if session.canvas.is_none() {
            let size = Size::from((size.w, size.h));
            let texture = renderer.create_buffer(Fourcc::Abgr8888, size)?;
            let damage =
                OutputDamageTracker::new((size.w, size.h), self.settings.scale, Transform::Normal);
            session.canvas = Some(Canvas { texture, damage, is_new: true });
        }
        let canvas = session.canvas.as_mut().context("The picture lacks its canvas")?;
        let mut target = renderer.bind(&mut canvas.texture)?;
        let age = usize::from(!canvas.is_new);
        let drawn = canvas.damage.render_output(renderer, &mut target, age, &elements, clear)?;
        let changes = drawn.damage.and_then(|parts| bounds(parts, whole));
        session.changed = false;
        let changes = if canvas.is_new { Some(whole) } else { changes };
        // The request waits for the next change.
        let Some(changes) = changes else {
            return Ok(());
        };

        let frame = session.frame.as_ref().context("The request has ended")?;
        let buffer = frame.buffer.as_ref().context("The request lacks a buffer")?;
        let changes = Rectangle::new(
            (changes.loc.x, changes.loc.y).into(),
            (changes.size.w, changes.size.h).into(),
        );
        let part = frame.outdated.map_or(changes, |outdated| outdated.merge(changes));
        let part = part.intersection(Rectangle::from_size((size.w, size.h).into()));
        let part = part.context("The request is for a part outside the picture")?;
        let copy = renderer.copy_framebuffer(&target, part, Fourcc::Argb8888)?;
        let pixels = renderer.map_texture(&copy)?;
        write(buffer, (size.w, size.h), format, part, pixels)?;
        canvas.is_new = false;

        let time = std::time::Duration::from(self.clock.now());
        let seconds = time.as_secs();
        frame.object.transform(wl_output::Transform::Normal);
        frame.object.damage(changes.loc.x, changes.loc.y, changes.size.w, changes.size.h);
        #[expect(clippy::cast_possible_truncation, reason = "The protocol divides the number")]
        frame.object.presentation_time((seconds >> 32) as u32, seconds as u32, time.subsec_nanos());
        frame.object.ready();
        session.frame = None;
        Ok(())
    }

    /// The windows of which a component gets pictures.
    pub fn captured_windows(&self) -> impl Iterator<Item = &Window> {
        self.captures.sessions.iter().filter_map(|session| match &session.source {
            Source::Window(id) => Some(&self.windows.get(id)?.window),
            Source::Screen(_) => None,
        })
    }

    /// Ends the sessions of a source that does not exist any more.
    pub fn forget_source(&mut self, source: &Source) {
        self.stop_captures(|other| other == source);
    }

    /// Ends each session, because the user does not want to share anything any more.
    pub fn stop_sharing(&mut self) {
        self.stop_captures(|_| true);
    }

    fn stop_captures(&mut self, ends: impl Fn(&Source) -> bool) {
        let ended: Vec<Session> =
            self.captures.sessions.extract_if(.., |session| ends(&session.source)).collect();
        if ended.is_empty() {
            return;
        }
        for session in ended {
            session.stop();
        }
        self.sharing_changed();
    }

    fn sharing_changed(&mut self) {
        self.report();
        self.plan_idle();
    }
}

/// Returns the smallest rectangle around some parts of a picture.
fn bounds(
    parts: &[Rectangle<i32, Physical>],
    whole: Rectangle<i32, Physical>,
) -> Option<Rectangle<i32, Physical>> {
    let around = parts.iter().copied().reduce(Rectangle::merge)?;
    around.intersection(whole).filter(|around| !around.is_empty())
}

/// Copies the pixels of a part into a buffer of a component.
fn write(
    buffer: &WlBuffer,
    (width, height): (i32, i32),
    format: Format,
    part: Rectangle<i32, Buffer>,
    pixels: &[u8],
) -> Result<()> {
    with_buffer_contents_mut(buffer, |start, length, data| {
        let fits = (data.width, data.height) == (width, height)
            && data.stride >= width * PIXEL
            && data.format == format;
        ensure!(fits, "The buffer has another size or format");
        let row = usize::try_from(part.size.w * PIXEL)?;
        let (stride, first) = (usize::try_from(data.stride)?, usize::try_from(data.offset)?);
        let left = usize::try_from(part.loc.x * PIXEL)?;
        let top = usize::try_from(part.loc.y)?;
        for (index, line) in pixels.chunks_exact(row).enumerate() {
            let at = first + (top + index) * stride + left;
            ensure!(at + row <= length, "The buffer is too small");
            #[expect(unsafe_code, reason = "The line fits into the memory after the check above")]
            unsafe {
                ptr::copy_nonoverlapping(line.as_ptr(), start.add(at), row);
            }
        }
        Ok(())
    })?
}
