//! The objects of `ext-image-capture-source` and `ext-image-copy-capture`. Only the components of Jamb see them.

use smithay::output::Output;
use smithay::reexports::wayland_protocols::ext::foreign_toplevel_list::v1::server::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::ext_foreign_toplevel_image_capture_source_manager_v1::{
    self as window_sources, ExtForeignToplevelImageCaptureSourceManagerV1,
};
use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::ext_image_capture_source_v1::{
    self as source, ExtImageCaptureSourceV1,
};
use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::ext_output_image_capture_source_manager_v1::{
    self as screen_sources, ExtOutputImageCaptureSourceManagerV1,
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_cursor_session_v1::{
    self as cursor_session, ExtImageCopyCaptureCursorSessionV1,
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::{
    self as frame, ExtImageCopyCaptureFrameV1, FailureReason,
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_manager_v1::{
    self as manager, ExtImageCopyCaptureManagerV1, Options,
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_session_v1::{
    self as session, ExtImageCopyCaptureSessionV1,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{
    Client as WaylandClient, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    WEnum,
};
use smithay::utils::{Rectangle, Size};
use smithay::wayland::foreign_toplevel_list::{
    ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
};

use super::{Follower, Frame, Part, Session, Source};
use crate::state::{Client, Jamb};

pub fn is_component(client: &WaylandClient) -> bool {
    client.get_data::<Client>().is_some_and(|data| data.component)
}

/// Offers the protocols to the components.
pub fn offer(display: &DisplayHandle) {
    display.create_global::<Jamb, ExtOutputImageCaptureSourceManagerV1, _>(1, ());
    display.create_global::<Jamb, ExtForeignToplevelImageCaptureSourceManagerV1, _>(1, ());
    display.create_global::<Jamb, ExtImageCopyCaptureManagerV1, _>(1, ());
}

/// A manager without data, which only the components see.
macro_rules! offer_to_components {
    ($manager:ty) => {
        impl GlobalDispatch<$manager, ()> for Jamb {
            fn bind(
                _: &mut Self,
                _: &DisplayHandle,
                _: &WaylandClient,
                manager: New<$manager>,
                (): &(),
                objects: &mut DataInit<'_, Self>,
            ) {
                objects.init(manager, ());
            }

            fn can_view(client: WaylandClient, (): &()) -> bool {
                is_component(&client)
            }
        }
    };
}

offer_to_components!(ExtOutputImageCaptureSourceManagerV1);
offer_to_components!(ExtForeignToplevelImageCaptureSourceManagerV1);
offer_to_components!(ExtImageCopyCaptureManagerV1);

impl ForeignToplevelListHandler for Jamb {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.captures.windows
    }
}

smithay::delegate_foreign_toplevel_list!(Jamb);

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, ()> for Jamb {
    fn request(
        _: &mut Self,
        _: &WaylandClient,
        _: &ExtOutputImageCaptureSourceManagerV1,
        request: screen_sources::Request,
        (): &(),
        _: &DisplayHandle,
        objects: &mut DataInit<'_, Self>,
    ) {
        if let screen_sources::Request::CreateSource { source, output } = request {
            objects.init(source, Output::from_resource(&output).map(Source::Screen));
        }
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for Jamb {
    fn request(
        jamb: &mut Self,
        _: &WaylandClient,
        _: &ExtForeignToplevelImageCaptureSourceManagerV1,
        request: window_sources::Request,
        (): &(),
        _: &DisplayHandle,
        objects: &mut DataInit<'_, Self>,
    ) {
        if let window_sources::Request::CreateSource { source, toplevel_handle } = request {
            objects.init(source, jamb.source_of(&toplevel_handle));
        }
    }
}

impl Dispatch<ExtImageCaptureSourceV1, Option<Source>> for Jamb {
    fn request(
        _: &mut Self,
        _: &WaylandClient,
        _: &ExtImageCaptureSourceV1,
        _: source::Request,
        _: &Option<Source>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Jamb {
    fn source_of(&self, handle: &ExtForeignToplevelHandleV1) -> Option<Source> {
        let wanted = ForeignToplevelHandle::from_resource(handle)?.identifier();
        let mut windows = self.windows.iter();
        let (id, _) = windows.find(|(_, opened)| opened.handle.identifier() == wanted)?;
        Some(Source::Window(*id))
    }

    fn open_session(
        &mut self,
        object: ExtImageCopyCaptureSessionV1,
        source: &ExtImageCaptureSourceV1,
        part: Part,
    ) {
        let source = source.data::<Option<Source>>().cloned().flatten();
        let size = source.as_ref().and_then(|source| self.size_of(source, part));
        let (Some(source), Some(size)) = (source, size) else {
            object.stopped();
            return;
        };
        let size_unknown = Size::default();
        let mut session = Session {
            object,
            source,
            part,
            size: size_unknown,
            canvas: None,
            frame: None,
            changed: true,
        };
        session.announce(size);
        self.captures.sessions.push(session);
        self.sharing_changed();
        // A window that is not on a screen has to draw again.
        self.queue_draw();
    }

    fn session_with(&mut self, frame: &ExtImageCopyCaptureFrameV1) -> Option<&mut Session> {
        let has = |session: &&mut Session| {
            session.frame.as_ref().is_some_and(|other| other.object == *frame)
        };
        self.captures.sessions.iter_mut().find(has)
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for Jamb {
    fn request(
        jamb: &mut Self,
        _: &WaylandClient,
        manager: &ExtImageCopyCaptureManagerV1,
        request: manager::Request,
        (): &(),
        _: &DisplayHandle,
        objects: &mut DataInit<'_, Self>,
    ) {
        match request {
            manager::Request::CreateSession { session, source, options } => {
                let session = objects.init(session, ());
                let WEnum::Value(options) = options else {
                    manager.post_error(manager::Error::InvalidOption, "The option is unknown");
                    return;
                };
                let pointer = options.contains(Options::PaintCursors);
                jamb.open_session(session, &source, Part::Whole { pointer });
            }
            manager::Request::CreatePointerCursorSession { session, source, .. } => {
                let object = objects.init(session, source.clone());
                if let Some(source) = source.data::<Option<Source>>().cloned().flatten() {
                    let follower =
                        Follower { object, source, session: None, place: None, hotspot: None };
                    jamb.captures.followers.push(follower);
                    jamb.queue_draw();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, ExtImageCaptureSourceV1> for Jamb {
    fn request(
        jamb: &mut Self,
        _: &WaylandClient,
        object: &ExtImageCopyCaptureCursorSessionV1,
        request: cursor_session::Request,
        source: &ExtImageCaptureSourceV1,
        _: &DisplayHandle,
        objects: &mut DataInit<'_, Self>,
    ) {
        let cursor_session::Request::GetCaptureSession { session } = request else {
            return;
        };
        let session = objects.init(session, ());
        let mut followers = jamb.captures.followers.iter_mut();
        if let Some(follower) = followers.find(|follower| follower.object == *object) {
            if follower.session.is_some() {
                let error = cursor_session::Error::DuplicateSession;
                object.post_error(error, "The cursor has a session already");
                return;
            }
            follower.session = Some(session.clone());
        }
        jamb.open_session(session, source, Part::Cursor);
    }

    fn destroyed(
        jamb: &mut Self,
        _: ClientId,
        object: &ExtImageCopyCaptureCursorSessionV1,
        _: &ExtImageCaptureSourceV1,
    ) {
        jamb.captures.followers.retain(|follower| follower.object != *object);
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for Jamb {
    fn request(
        jamb: &mut Self,
        _: &WaylandClient,
        object: &ExtImageCopyCaptureSessionV1,
        request: session::Request,
        (): &(),
        _: &DisplayHandle,
        objects: &mut DataInit<'_, Self>,
    ) {
        let session::Request::CreateFrame { frame } = request else {
            return;
        };
        let frame = objects.init(frame, ());
        let mut sessions = jamb.captures.sessions.iter_mut();
        let Some(session) = sessions.find(|session| session.object == *object) else {
            return;
        };
        if session.frame.is_some() {
            let error = session::Error::DuplicateFrame;
            object.post_error(error, "The last frame still exists");
            return;
        }
        session.frame = Some(Frame { object: frame, buffer: None, outdated: None, waits: false });
    }

    fn destroyed(jamb: &mut Self, _: ClientId, object: &ExtImageCopyCaptureSessionV1, (): &()) {
        jamb.captures.sessions.retain(|session| session.object != *object);
        jamb.sharing_changed();
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for Jamb {
    fn request(
        jamb: &mut Self,
        _: &WaylandClient,
        object: &ExtImageCopyCaptureFrameV1,
        request: frame::Request,
        (): &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, frame::Request::Destroy) {
            return;
        }
        let Some(session) = jamb.session_with(object) else {
            // The session has ended before this request.
            if matches!(request, frame::Request::Capture) {
                object.failed(FailureReason::Stopped);
            }
            return;
        };
        let changed = session.changed;
        let Some(frame) = session.frame.as_mut().filter(|frame| !frame.waits) else {
            object.post_error(frame::Error::AlreadyCaptured, "The frame has its request already");
            return;
        };
        match request {
            frame::Request::AttachBuffer { buffer } => frame.buffer = Some(buffer),
            frame::Request::DamageBuffer { x, y, width, height } => {
                if x < 0 || y < 0 || width <= 0 || height <= 0 {
                    let error = frame::Error::InvalidBufferDamage;
                    object.post_error(error, "The area is not valid");
                    return;
                }
                let part = Rectangle::new((x, y).into(), (width, height).into());
                frame.outdated = Some(frame.outdated.map_or(part, |other| other.merge(part)));
            }
            frame::Request::Capture if frame.buffer.is_none() => {
                object.post_error(frame::Error::NoBuffer, "The frame lacks a buffer");
            }
            frame::Request::Capture => {
                frame.waits = true;
                if changed {
                    jamb.queue_draw();
                }
            }
            _ => {}
        }
    }

    fn destroyed(jamb: &mut Self, _: ClientId, object: &ExtImageCopyCaptureFrameV1, (): &()) {
        if let Some(session) = jamb.session_with(object) {
            session.frame = None;
        }
    }
}
