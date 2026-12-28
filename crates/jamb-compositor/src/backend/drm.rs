//! The screens, the keyboard and the pointer of the computer.

use std::collections::HashMap;

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::compositor::{DrmCompositor, FrameFlags};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmEvent, DrmNode};
use smithay::backend::egl::context::ContextPriority;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::input::InputEvent;
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::session::libseat::{LibSeatSession, LibSeatSessionNotifier};
use smithay::backend::session::{Event as SessionEvent, Session as _};
use smithay::backend::udev::{UdevBackend, UdevEvent, primary_gpu};
use smithay::output::{Mode, Output, PhysicalProperties};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::drm::control::{ModeTypeFlags, connector, crtc};
use smithay::reexports::input::{Device, Libinput};
use smithay::reexports::rustix::fs::OFlags;
use smithay::utils::DeviceFd;
use smithay_drm_extras::drm_scanner::{DrmScanEvent, DrmScanner};

use super::{Backend, Elements};
use crate::render::Element;
use crate::settings::Touchpad;
use crate::state::Jamb;

type Exporter = GbmFramebufferExporter<DrmDeviceFd>;
type Manager = DrmOutputManager<GbmAllocator<DrmDeviceFd>, Exporter, (), DrmDeviceFd>;
type Screen = DrmOutput<GbmAllocator<DrmDeviceFd>, Exporter, (), DrmDeviceFd>;

/// 8 bits for each color. Every panel and every graphics card has these.
const FORMATS: [Fourcc; 2] = [Fourcc::Xrgb8888, Fourcc::Argb8888];

pub struct Session {
    seat: LibSeatSession,
    node: DrmNode,
    renderer: GlesRenderer,
    manager: Manager,
    scanner: DrmScanner,
    screens: HashMap<crtc::Handle, (Output, Screen)>,
    sources: Option<(LibSeatSessionNotifier, DrmDeviceNotifier)>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("node", &self.node).finish_non_exhaustive()
    }
}

impl Session {
    pub fn new() -> Result<Self> {
        let (mut seat, seat_notifier) = LibSeatSession::new()
            .context("Could not get the seat. Is this a login on a virtual terminal?")?;
        let path = primary_gpu(seat.seat())?.context("There is no graphics card")?;
        let node = DrmNode::from_path(&path)?;
        tracing::info!("The graphics card is {}", path.display());

        let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
        let file = DrmDeviceFd::new(DeviceFd::from(seat.open(&path, flags)?));
        let (device, device_notifier) = DrmDevice::new(file.clone(), true)?;
        let gbm = GbmDevice::new(file)?;
        let renderer = renderer(&gbm)?;

        let flags = GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT;
        let render_formats = renderer.egl_context().dmabuf_render_formats().clone();
        let manager = DrmOutputManager::new(
            device,
            GbmAllocator::new(gbm.clone(), flags),
            GbmFramebufferExporter::new(gbm.clone(), Some(node)),
            Some(gbm),
            FORMATS,
            render_formats,
        );
        Ok(Self {
            seat,
            node,
            renderer,
            manager,
            scanner: DrmScanner::new(),
            screens: HashMap::new(),
            sources: Some((seat_notifier, device_notifier)),
        })
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        &mut self.renderer
    }

    pub fn switch_terminal(&mut self, number: i32) {
        if let Err(error) = self.seat.change_vt(number) {
            tracing::warn!("Could not change to virtual terminal {number}: {error}");
        }
    }

    pub fn draw(
        &mut self,
        output: &Output,
        elements: &mut Elements<'_>,
        clear: Color32F,
    ) -> Result<bool> {
        if !self.seat.is_active() {
            return Ok(false);
        }
        let screen = self.screens.values_mut().find(|(other, _)| other == output);
        let (_, screen) = screen.context("The screen is not connected")?;
        let elements = elements(&mut self.renderer);
        let frame = screen
            .render_frame(&mut self.renderer, &elements, clear, FrameFlags::DEFAULT)
            .map_err(|error| anyhow!("{error}"))?;
        if frame.is_empty {
            return Ok(false);
        }
        screen.queue_frame(()).map_err(|error| anyhow!("{error}"))?;
        Ok(true)
    }

    pub fn turn_off(&mut self) -> bool {
        if !self.seat.is_active() {
            return false;
        }
        for (output, screen) in self.screens.values() {
            clear(output, screen);
        }
        true
    }

    pub fn turn_off_output(&mut self, output: &Output) {
        if self.seat.is_active()
            && let Some((_, screen)) = self.screens.values().find(|(other, _)| other == output)
        {
            clear(output, screen);
        }
    }

    fn connect(&mut self, connector: &connector::Info, crtc: crtc::Handle) -> Result<Output> {
        let name = format!("{}-{}", connector.interface().as_str(), connector.interface_id());
        let preferred = |mode: &&smithay::reexports::drm::control::Mode| {
            mode.mode_type().contains(ModeTypeFlags::PREFERRED)
        };
        let modes = connector.modes();
        let mode =
            *modes.iter().find(preferred).or(modes.first()).context("The screen lacks a mode")?;
        let (width, height) = connector.size().unwrap_or((0, 0));
        let millimeters = |length: u32| i32::try_from(length).unwrap_or(0);
        let properties = PhysicalProperties {
            size: (millimeters(width), millimeters(height)).into(),
            subpixel: connector.subpixel().into(),
            make: "Unknown".into(),
            model: name.clone(),
        };
        let output = Output::new(name, properties);
        let shown = Mode::from(mode);
        output.set_preferred(shown);
        output.change_current_state(Some(shown), None, None, None);
        let screen = self
            .manager
            .initialize_output::<_, Element>(
                crtc,
                mode,
                &[connector.handle()],
                &output,
                None,
                &mut self.renderer,
                &DrmOutputRenderElements::default(),
            )
            .map_err(|error| anyhow!("{error}"))?;
        self.screens.insert(crtc, (output.clone(), screen));
        Ok(output)
    }
}

fn clear(output: &Output, screen: &Screen) {
    if let Err(error) = screen.with_compositor(DrmCompositor::clear) {
        tracing::warn!("Could not turn {} off: {error}", output.name());
    }
}

#[expect(unsafe_code, reason = "EGL is a C library, and this is the only context of the thread")]
fn renderer(gbm: &GbmDevice<DrmDeviceFd>) -> Result<GlesRenderer> {
    let display = unsafe { EGLDisplay::new(gbm.clone()) }?;
    let context = EGLContext::new_with_priority(&display, ContextPriority::High)?;
    Ok(unsafe { GlesRenderer::new(context) }?)
}

fn session(jamb: &mut Jamb) -> Option<&mut Session> {
    match &mut jamb.backend {
        Backend::Session(session) => Some(session),
        _ => None,
    }
}

pub fn start(jamb: &mut Jamb) -> Result<()> {
    let session = session(jamb).context("This is not a session")?;
    let seat = session.seat.clone();
    let (seat_events, screen_events) =
        session.sources.take().context("The session runs already")?;
    let seat_name = seat.seat();
    let mut input = Libinput::new_with_udev(LibinputSessionInterface::from(seat));
    input.udev_assign_seat(&seat_name).map_err(|()| anyhow!("Could not read the input devices"))?;

    let events = jamb.events.clone();
    let source = LibinputInputBackend::new(input.clone());
    let inserted = events.insert_source(source, |mut event, (), jamb| {
        if let InputEvent::DeviceAdded { device } = &mut event {
            set_up(device, jamb.settings.touchpad);
        }
        jamb.handle_input(event);
    });
    inserted.map_err(|error| error.error)?;

    let inserted = events.insert_source(seat_events, move |event, &mut (), jamb| match event {
        SessionEvent::PauseSession => {
            input.suspend();
            if let Some(session) = self::session(jamb) {
                session.manager.pause();
            }
        }
        SessionEvent::ActivateSession => {
            if input.resume().is_err() {
                tracing::error!("Could not read the input devices again");
            }
            if let Some(session) = self::session(jamb)
                && let Err(error) = session.manager.activate(false)
            {
                tracing::error!("Could not use the screens again: {error}");
            }
            scan(jamb);
            jamb.active();
            jamb.restart_drawing();
            jamb.turn_off_covered();
        }
    });
    inserted.map_err(|error| error.error)?;

    let inserted = events.insert_source(screen_events, |event, _, jamb| match event {
        DrmEvent::VBlank(crtc) => finish_frame(jamb, crtc),
        DrmEvent::Error(error) => tracing::error!("The graphics card reported an error: {error}"),
    });
    inserted.map_err(|error| error.error)?;

    let devices = UdevBackend::new(&seat_name)?;
    let inserted = events.insert_source(devices, |event, (), jamb| {
        if let UdevEvent::Changed { device_id } = event
            && self::session(jamb).is_some_and(|session| session.node.dev_id() == device_id)
        {
            scan(jamb);
        }
    });
    inserted.map_err(|error| error.error)?;
    scan(jamb);
    Ok(())
}

fn set_up(device: &mut Device, touchpad: Touchpad) {
    if device.config_tap_finger_count() == 0 {
        return;
    }
    let tap = device.config_tap_set_enabled(touchpad.tap);
    let scroll = device.config_scroll_set_natural_scroll_enabled(touchpad.natural_scroll);
    if tap.is_err() || scroll.is_err() {
        tracing::warn!("The touchpad {} does not accept its settings", device.name());
    }
}

/// Finds the screens that were connected or disconnected.
fn scan(jamb: &mut Jamb) {
    let Some(session) = session(jamb) else {
        return;
    };
    let changes = match session.scanner.scan_connectors(session.manager.device()) {
        Ok(changes) => changes,
        Err(error) => {
            tracing::warn!("Could not read the connected screens: {error}");
            return;
        }
    };
    for change in changes {
        match change {
            DrmScanEvent::Connected { connector, crtc: Some(crtc) } => {
                let Some(session) = self::session(jamb) else {
                    return;
                };
                match session.connect(&connector, crtc) {
                    Ok(output) => jamb.connect_output(&output),
                    Err(error) => tracing::warn!("Could not use a screen: {error:#}"),
                }
            }
            DrmScanEvent::Disconnected { crtc: Some(crtc), .. } => {
                let removed = self::session(jamb).and_then(|session| session.screens.remove(&crtc));
                if let Some((output, _)) = removed {
                    jamb.disconnect_output(&output);
                }
            }
            _ => {}
        }
    }
}

/// Starts the next frame shortly before the screen needs it, so that it has the latest input.
fn finish_frame(jamb: &mut Jamb, crtc: crtc::Handle) {
    let Some((output, screen)) = session(jamb).and_then(|session| session.screens.get_mut(&crtc))
    else {
        return;
    };
    if let Err(error) = screen.frame_submitted() {
        tracing::warn!("A frame did not reach the screen: {error}");
    }
    let output = output.clone();
    let refresh = output.current_mode().map_or(60_000, |mode| mode.refresh.max(1_000));
    let delay = Duration::from_secs_f64(1_000.0 / f64::from(refresh) * 0.6);
    let inserted = jamb.events.insert_source(Timer::from_duration(delay), move |_, (), jamb| {
        jamb.frame_shown(&output);
        TimeoutAction::Drop
    });
    if let Err(error) = inserted {
        tracing::error!("Could not start a timer: {error}");
    }
}
