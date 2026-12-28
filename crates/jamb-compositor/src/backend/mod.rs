//! The three places in which the compositor can run.

mod drm;
mod headless;
mod nested;
mod reserve;

use std::path::PathBuf;

use anyhow::Result;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::egl::EGLDevice;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{Color32F, ImportDma, ImportMemWl};
use smithay::output::Output;
use smithay::wayland::dmabuf::DmabufFeedbackBuilder;

use crate::render::Element;
use crate::state::Jamb;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The compositor controls the screens of the computer.
    Session,
    /// The compositor is a window of another desktop.
    Window,
    /// The compositor has a virtual screen of this size and simulated input. A test can connect more screens.
    Headless((i32, i32)),
}

#[derive(Debug)]
pub enum Backend {
    Session(Box<drm::Session>),
    Window(Box<nested::Nested>),
    Headless(Box<headless::Headless>),
}

/// Builds the elements of a frame from the highest to the lowest one.
pub type Elements<'a> = dyn FnMut(&mut GlesRenderer) -> Vec<Element> + 'a;

impl Backend {
    pub fn new(kind: &Kind) -> Result<Self> {
        Ok(match kind {
            Kind::Session => Self::Session(Box::new(drm::Session::new()?)),
            Kind::Window => Self::Window(Box::new(nested::Nested::new()?)),
            Kind::Headless(size) => Self::Headless(Box::new(headless::Headless::new(*size)?)),
        })
    }

    /// Connects the outputs and the input to the event loop.
    pub fn start(jamb: &mut Jamb) -> Result<()> {
        jamb.share_formats();
        match &jamb.backend {
            Self::Session(_) => drm::start(jamb),
            Self::Window(_) => nested::start(jamb),
            Self::Headless(_) => {
                headless::start(jamb);
                Ok(())
            }
        }
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        match self {
            Self::Session(session) => session.renderer(),
            Self::Window(nested) => nested.renderer(),
            Self::Headless(headless) => headless.renderer(),
        }
    }

    /// Draws a frame. The result is true if [`Jamb::frame_shown`] follows from the backend.
    pub fn draw(
        &mut self,
        output: &Output,
        elements: &mut Elements<'_>,
        clear: Color32F,
    ) -> Result<bool> {
        match self {
            Self::Session(session) => session.draw(output, elements, clear),
            Self::Window(nested) => nested.draw(elements, clear).map(|()| false),
            Self::Headless(headless) => headless.draw(output, elements, clear).map(|()| false),
        }
    }

    /// Checks whether the graphics card can read a buffer.
    pub fn accepts(&mut self, buffer: &Dmabuf) -> bool {
        self.renderer().import_dmabuf(buffer, None).is_ok()
    }

    pub fn is_session(&self) -> bool {
        matches!(self, Self::Session(_))
    }

    /// The compositor is a window of another desktop.
    pub fn is_window(&self) -> bool {
        matches!(self, Self::Window(_))
    }

    pub fn is_headless(&self) -> bool {
        matches!(self, Self::Headless(_))
    }

    /// Changes to another virtual terminal.
    pub fn switch_terminal(&mut self, number: i32) {
        if let Self::Session(session) = self {
            session.switch_terminal(number);
        }
    }

    /// Turns the screens off until the next frame. The result is false if they stay on.
    pub fn turn_off(&mut self) -> bool {
        match self {
            Self::Session(session) => session.turn_off(),
            Self::Window(_) => false,
            Self::Headless(_) => true,
        }
    }

    /// Turns one screen off until its next frame.
    pub fn turn_off_output(&mut self, output: &Output) {
        if let Self::Session(session) = self {
            session.turn_off_output(output);
        }
    }

    /// Writes the next frame of an output to a file, of the first one without a name.
    pub fn request_picture(&mut self, path: PathBuf, output: Option<&str>) {
        if let Self::Headless(headless) = self {
            headless.request_picture(path, output);
        }
    }
}

impl Jamb {
    /// Reports the buffer formats of the graphics card to the clients.
    fn share_formats(&mut self) {
        let renderer = self.backend.renderer();
        self.protocols.shm.update_formats(renderer.shm_formats());
        let device = EGLDevice::device_for_display(renderer.egl_context().display())
            .and_then(|device| device.try_get_render_node());
        let formats = renderer.dmabuf_formats();
        let Ok(Some(node)) = device else {
            tracing::info!("The renderer runs without a device, so clients use shared memory");
            return;
        };
        match DmabufFeedbackBuilder::new(node.dev_id(), formats).build() {
            Ok(feedback) => {
                self.protocols
                    .dmabuf
                    .create_global_with_default_feedback::<Self>(&self.display, &feedback);
            }
            Err(error) => tracing::warn!("Could not share buffers with the clients: {error}"),
        }
    }
}
