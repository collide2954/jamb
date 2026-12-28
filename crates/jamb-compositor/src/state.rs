//! The state of the compositor and its event loop.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;
use std::{env, fs, mem};

use anyhow::{Context, Result};
use jamb_control::{BAR_HEIGHT, Unread};
use jamb_desk::{Desk, Rect, WindowId};
use smithay::backend::renderer::element::Id;
use smithay::desktop::{PopupGrab, PopupManager, Space, Window};
use smithay::input::keyboard::{KeyboardHandle, Keycode, XkbConfig};
use smithay::input::pointer::{CursorImageStatus, PointerHandle};
use smithay::input::{Seat, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction};
use smithay::reexports::wayland_server::backend::{
    ClientData, ClientId, DisconnectReason, GlobalId,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{Clock, Logical, Monotonic, Point, SERIAL_COUNTER};
use smithay::wayland::compositor::{CompositorClientState, CompositorState};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::DmabufState;
use smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle;
use smithay::wayland::fractional_scale::FractionalScaleManagerState;
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::xdg_activation::XdgActivationState;

use crate::backend::{Backend, Kind};
use crate::background::Background;
use crate::capture::{Captures, Source};
use crate::cards::Card;
use crate::control::Control;
use crate::cursor::Cursors;
use crate::frame::{Edge, Programs};
use crate::idle::Idle;
use crate::levels::Levels;
use crate::lock::Lock;
use crate::login::Order;
use crate::overlay::Overlay;
use crate::restore::Restore;
use crate::settings::Settings;
use crate::x11::{X11, is_same_app};
use crate::{apps, session, shell};

/// The time that apps have to notice that an output is gone.
const FORGET: Duration = Duration::from_secs(5);

/// The delay and the rate of the key repetition.
const REPEAT: (i32, i32) = (500, 33);

#[derive(Debug)]
pub struct Jamb {
    pub display: DisplayHandle,
    pub events: LoopHandle<'static, Self>,
    pub signal: LoopSignal,
    pub clock: Clock<Monotonic>,
    pub settings: Settings,
    pub backend: Backend,
    pub programs: Programs,
    pub control: Control,
    pub protocols: Protocols,
    /// The variables for the programs that the compositor starts.
    pub environment: Vec<(&'static str, String)>,
    /// The display for X11 apps, if the program for it is installed.
    pub x11: Option<X11>,

    pub desk: Desk,
    pub restore: Restore,
    pub space: Space<Window>,
    pub popups: PopupManager,
    /// The grab of the last menu.
    pub menu: Option<PopupGrab<Self>>,
    /// A menu has closed since the last group of events.
    pub menu_closed: bool,
    /// The window that has lost the focus to another app. It can still have an open menu.
    pub left: Option<WlSurface>,
    pub windows: BTreeMap<WindowId, Opened>,
    /// Windows without a first frame, whose size is still unknown.
    pub unopened: Vec<Window>,
    pub bars: Vec<Window>,
    pub cards: Vec<Card>,
    pub overlay: Option<Overlay>,
    /// The number of overlays that this session has opened.
    pub overlays: u64,
    /// The apps with notifications that the user has not seen in the list.
    pub unread: Vec<Unread>,
    pub lock: Option<Lock>,
    pub idle: Idle,
    pub levels: Levels,
    pub background: Background,
    pub captures: Captures,
    /// The identity of the area that covers a locked session.
    pub cover: Id,
    /// The identity of the dark layer over a dimmed screen.
    pub shade: Id,
    pub dimness: Id,
    /// The number of lock screens that this session has started.
    pub locks: u64,
    /// The ID of the next window. The start of an app compares it to see whether a window opened.
    pub next_id: Arc<AtomicU64>,

    _seat: Seat<Self>,
    pub keyboard: KeyboardHandle<Self>,
    pub pointer: PointerHandle<Self>,
    /// Keys whose press ran an action. Their release does not reach the app either.
    pub held: Vec<Keycode>,
    pub cursor: CursorImageStatus,
    pub cursors: Cursors,
    pub drag_icon: Option<WlSurface>,

    frames: Vec<(Output, Frame)>,
    /// The lid of the laptop is closed.
    pub lid_closed: bool,
    /// logind ignores the lid, because there is another monitor.
    ignores_lid: bool,
    /// The screen of the laptop while it is off below the lid, and its right edge.
    covered: Option<(Output, i32)>,
    /// The outputs that the apps know.
    shared: Vec<(Output, GlobalId)>,
}

/// A window with a size.
#[derive(Debug)]
pub struct Opened {
    pub window: Window,
    /// The name of the window for the components that capture it.
    pub handle: ForeignToplevelHandle,
    pub edge: Edge,
    /// The size and the edges of a resize that the app has not finished.
    pub resize: Option<Resize>,
}

/// The edges that move during a resize.
#[expect(clippy::struct_excessive_bools, reason = "Each edge is either moved or not")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resize {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

#[derive(Debug)]
pub struct Protocols {
    pub compositor: CompositorState,
    pub shell: XdgShellState,
    pub shm: ShmState,
    pub dmabuf: DmabufState,
    pub seat: SeatState<Jamb>,
    pub data_device: DataDeviceState,
    pub primary_selection: PrimarySelectionState,
    pub activation: XdgActivationState,
    _decoration: XdgDecorationState,
    _output: OutputManagerState,
    _viewporter: ViewporterState,
    _fractional_scale: FractionalScaleManagerState,
    _cursor_shape: CursorShapeManagerState,
    _single_pixel: SinglePixelBufferState,
    _idle_inhibit: IdleInhibitManagerState,
}

impl Protocols {
    fn new(display: &DisplayHandle) -> Self {
        Self {
            compositor: CompositorState::new_v6::<Jamb>(display),
            shell: XdgShellState::new::<Jamb>(display),
            shm: ShmState::new::<Jamb>(display, Vec::new()),
            dmabuf: DmabufState::new(),
            seat: SeatState::new(),
            data_device: DataDeviceState::new::<Jamb>(display),
            primary_selection: PrimarySelectionState::new::<Jamb>(display),
            activation: XdgActivationState::new::<Jamb>(display),
            _decoration: XdgDecorationState::new::<Jamb>(display),
            _output: OutputManagerState::new_with_xdg_output::<Jamb>(display),
            _viewporter: ViewporterState::new::<Jamb>(display),
            _fractional_scale: FractionalScaleManagerState::new::<Jamb>(display),
            _cursor_shape: CursorShapeManagerState::new::<Jamb>(display),
            _single_pixel: SinglePixelBufferState::new::<Jamb>(display),
            _idle_inhibit: IdleInhibitManagerState::new::<Jamb>(display),
        }
    }
}

#[derive(Debug, Default)]
pub struct Client {
    pub compositor: CompositorClientState,
    /// The client connected through the socket for the components of Jamb.
    pub component: bool,
}

impl ClientData for Client {
    fn initialized(&self, _client: ClientId) {}
    fn disconnected(&self, _client: ClientId, _reason: DisconnectReason) {}
}

/// The progress of the next frame of an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    Idle,
    Queued,
    /// A frame is on its way to the screen. Another one follows if `again` is true.
    Waiting {
        again: bool,
    },
}

/// Runs the compositor until the user logs out. After a crash, it starts locked and opens the same apps again.
pub fn run(kind: &Kind, again: bool, program: &[String]) -> Result<()> {
    let mut events: EventLoop<'static, Jamb> = EventLoop::try_new()?;
    let display: Display<Jamb> = Display::new()?;
    let handle = display.handle();
    let (folder, sockets) = listen(&events.handle())?;
    dispatch_clients(&events.handle(), display)?;

    let settings = Settings::load();
    let mut protocols = Protocols::new(&handle);
    let mut seat = protocols.seat.new_wl_seat(&handle, "seat0");
    let keyboard = seat
        .add_keyboard(XkbConfig::default(), REPEAT.0, REPEAT.1)
        .context("The keyboard layout is not valid")?;
    let pointer = seat.add_pointer();
    let control = Control::listen(&events.handle(), &folder.0.join("control"))?;
    let x11 = X11::listen(&events.handle());
    let x11 = x11.inspect_err(|error| tracing::warn!("X11 apps cannot run: {error:#}")).ok();
    let environment = session::environment(&sockets, control.path(), x11.as_ref());

    let mut backend = Backend::new(kind)?;
    let programs = Programs::new(backend.renderer())?;

    let background = Background::new(&events.handle(), settings.picture.clone());
    let levels = Levels::new(&events.handle())?;
    let captures = Captures::new(&handle);

    let mut desk = Desk::new(BAR_HEIGHT);
    let mut restore = Restore::new(matches!(kind, Kind::Window));
    if again {
        restore.read(&mut desk);
    }

    let mut jamb = Jamb {
        display: handle,
        events: events.handle(),
        signal: events.get_signal(),
        clock: Clock::new(),
        settings,
        backend,
        programs,
        control,
        protocols,
        environment,
        x11,
        desk,
        restore,
        space: Space::default(),
        popups: PopupManager::default(),
        menu: None,
        menu_closed: false,
        left: None,
        windows: BTreeMap::new(),
        unopened: Vec::new(),
        bars: Vec::new(),
        cards: Vec::new(),
        overlay: None,
        overlays: 0,
        unread: Vec::new(),
        lock: None,
        idle: Idle::new(),
        levels,
        background,
        captures,
        cover: Id::new(),
        shade: Id::new(),
        dimness: Id::new(),
        locks: 0,
        next_id: Arc::new(AtomicU64::new(1)),
        _seat: seat,
        keyboard,
        pointer,
        held: Vec::new(),
        cursor: CursorImageStatus::default_named(),
        cursors: Cursors::load(),
        drag_icon: None,
        frames: Vec::new(),
        lid_closed: false,
        ignores_lid: false,
        covered: None,
        shared: Vec::new(),
    };
    Backend::start(&mut jamb)?;
    jamb.start_idle();
    if again {
        jamb.lock(false);
        // The user can be away, so the session never opens without its password.
        anyhow::ensure!(jamb.is_locked(), "The session cannot start again without a lock screen");
        jamb.restore_session();
    }
    session::start(&jamb, kind);
    if !program.is_empty() {
        let app = apps::app_of(program);
        apps::spawn(&jamb, app, app, program);
    }
    events.run(None, &mut jamb, Jamb::finish_events).context("The event loop ended")?;
    jamb.restore.forget();
    Ok(())
}

/// The names of the two Wayland sockets.
#[derive(Debug)]
pub struct Sockets {
    pub apps: String,
    /// The absolute path of the socket for the components of Jamb.
    pub components: String,
}

/// A folder that exists as long as the compositor runs.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn listen(events: &LoopHandle<'static, Jamb>) -> Result<(Folder, Sockets)> {
    let runtime = env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let apps = ListeningSocketSource::new_auto().context("Could not create a Wayland socket")?;
    let name = apps.socket_name().to_string_lossy().into_owned();
    let folder = format!("jamb-{name}");
    let path = PathBuf::from(&runtime).join(&folder);
    let _ = fs::remove_dir_all(&path);
    fs::create_dir(&path).with_context(|| format!("Could not create {}", path.display()))?;
    let components = ListeningSocketSource::with_name(&format!("{folder}/components"))
        .context("Could not create the socket for the components")?;
    let sockets =
        Sockets { apps: name, components: path.join("components").to_string_lossy().into_owned() };
    for (socket, component) in [(apps, false), (components, true)] {
        let accepted = events.insert_source(socket, move |stream, (), jamb| {
            let client = Client { component, ..Client::default() };
            if let Err(error) = jamb.display.insert_client(stream, Arc::new(client)) {
                tracing::warn!("Could not accept a client: {error}");
            }
        });
        accepted.map_err(|error| error.error)?;
    }
    Ok((Folder(path), sockets))
}

fn dispatch_clients(events: &LoopHandle<'static, Jamb>, display: Display<Jamb>) -> Result<()> {
    let source = Generic::new(display, Interest::READ, Mode::Level);
    let inserted = events.insert_source(source, |_, display, jamb| {
        #[expect(
            unsafe_code,
            reason = "The display stays in this source and is never dropped here"
        )]
        unsafe { display.get_mut() }.dispatch_clients(jamb)?;
        Ok(PostAction::Continue)
    });
    inserted.map_err(|error| error.error)?;
    Ok(())
}

/// Recognizes the screen of a laptop by its connector.
fn is_built_in(output: &Output) -> bool {
    ["eDP-", "LVDS-", "DSI-"].iter().any(|connector| output.name().starts_with(connector))
}

impl Jamb {
    /// Runs after each group of events.
    fn finish_events(&mut self) {
        self.space.refresh();
        self.popups.cleanup();
        if mem::take(&mut self.menu_closed) {
            // Without this, the grab of the menu holds the focus until the next key.
            self.focus_keyboard();
            self.refresh_pointer();
        }
        self.close_left_menus();
        let queued: Vec<Output> = self
            .frames
            .iter()
            .filter(|(_, frame)| *frame == Frame::Queued)
            .map(|(output, _)| output.clone())
            .collect();
        for output in queued {
            self.draw(&output);
        }
        if let Err(error) = self.display.flush_clients() {
            tracing::warn!("Could not send events to the clients: {error}");
        }
    }

    /// Adds an output at the right of the others.
    pub fn connect_output(&mut self, output: &Output) {
        let scale = smithay::output::Scale::Fractional(self.settings.scale);
        output.change_current_state(None, None, Some(scale), None);
        let shown = self.desk.outputs().iter().map(|output| output.rect.right()).max();
        let covered = self.covered.as_ref().map(|(_, right)| *right);
        let right = shown.max(covered).unwrap_or(0);
        output.change_current_state(None, None, None, Some((right, 0).into()));
        self.show_output(output);
        self.follow_lid();
    }

    fn show_output(&mut self, output: &Output) {
        self.shared.push((output.clone(), output.create_global::<Self>(&self.display)));
        self.space.map_output(output, output.current_location());
        if self.frames.is_empty()
            && let Some(area) = self.space.output_geometry(output)
        {
            // The pointer starts in the middle, so that it covers no item of the bar.
            let middle = (area.loc.x + area.size.w / 2, area.loc.y + area.size.h / 2);
            self.pointer.set_location(Point::from(middle).to_f64());
        }
        self.frames.push((output.clone(), Frame::Idle));
        self.output_changed(output);
    }

    /// Reads the new mode of an output.
    pub fn output_changed(&mut self, output: &Output) {
        if let Some(area) = self.space.output_geometry(output) {
            let rect = Rect::new(area.loc.x, area.loc.y, area.size.w, area.size.h);
            self.desk.connect(&output.name(), rect);
        }
        self.background.request(output);
        self.arrange();
    }

    pub fn disconnect_output(&mut self, output: &Output) {
        if self.covered.take_if(|(covered, _)| covered == output).is_some() {
            return;
        }
        let is_last = self.frames.iter().all(|(other, _)| other == output);
        if is_last && let Some((covered, _)) = self.covered.take() {
            self.show_output(&covered);
        }
        self.hide_output(output);
        self.follow_lid();
    }

    pub fn set_lid(&mut self, closed: bool) {
        self.lid_closed = closed;
        self.follow_lid();
    }

    /// Turns the screen of the laptop off below a closed lid, if there is another one, and on again above it.
    pub fn follow_lid(&mut self) {
        let ignores_lid = self.frames.iter().any(|(output, _)| !is_built_in(output));
        if ignores_lid != self.ignores_lid {
            self.ignores_lid = ignores_lid;
            self.idle.order(Order::IgnoreLid(ignores_lid));
        }
        if !self.lid_closed {
            if let Some((covered, _)) = self.covered.take() {
                self.show_output(&covered);
            }
            return;
        }
        let (own, others): (Vec<Output>, Vec<Output>) =
            self.frames.iter().map(|(output, _)| output.clone()).partition(is_built_in);
        if let Some(own) = own.first()
            && !others.is_empty()
        {
            let right = self.space.output_geometry(own).map_or(0, |area| area.loc.x + area.size.w);
            self.hide_output(own);
            self.covered = Some((own.clone(), right));
            self.turn_off_covered();
        }
    }

    pub fn turn_off_covered(&mut self) {
        if let Some((covered, _)) = &self.covered {
            self.backend.turn_off_output(covered);
        }
    }

    fn hide_output(&mut self, output: &Output) {
        self.frames.retain(|(other, _)| other != output);
        self.forget_shared(output);
        self.space.unmap_output(output);
        self.background.forget(output);
        self.forget_source(&Source::Screen(output.clone()));
        self.desk.disconnect(&output.name());
        self.bars.retain(|bar| {
            let shown = shell::title(bar) != output.name();
            if !shown {
                self.space.unmap_elem(bar);
            }
            shown
        });
        self.arrange();
        self.move_pointer(self.pointer.current_location());
    }

    /// Tells the apps that an output is gone.
    fn forget_shared(&mut self, output: &Output) {
        for (_, id) in self.shared.extract_if(.., |(other, _)| other == output) {
            self.display.disable_global::<Self>(id.clone());
            // An app that starts to use the output at the same moment would otherwise get an error, which ends it.
            let timer = Timer::from_duration(FORGET);
            let inserted = self.events.insert_source(timer, move |_, (), jamb| {
                jamb.display.remove_global::<Self>(id.clone());
                TimeoutAction::Drop
            });
            if let Err(error) = inserted {
                tracing::error!("Could not start a timer: {error}");
            }
        }
    }

    pub fn queue_draw(&mut self) {
        for (_, frame) in &mut self.frames {
            *frame = match *frame {
                Frame::Idle | Frame::Queued => Frame::Queued,
                Frame::Waiting { .. } => Frame::Waiting { again: true },
            };
        }
    }

    /// Draws every output again, also one with a frame that never reached the screen.
    pub fn restart_drawing(&mut self) {
        for (_, frame) in &mut self.frames {
            *frame = Frame::Queued;
        }
    }

    fn set_frame(&mut self, output: &Output, next: Frame) -> Option<Frame> {
        let (_, frame) = self.frames.iter_mut().find(|(other, _)| other == output)?;
        Some(mem::replace(frame, next))
    }

    /// Continues after a frame has reached the screen.
    pub fn frame_shown(&mut self, output: &Output) {
        if self.set_frame(output, Frame::Idle) == Some(Frame::Waiting { again: true }) {
            self.set_frame(output, Frame::Queued);
        }
        self.finish_sleep();
    }

    fn draw(&mut self, output: &Output) {
        if self.idle.off {
            self.set_frame(output, Frame::Idle);
            return;
        }
        // The next frame differs from this one.
        let again = self.lock.as_ref().is_some_and(Lock::is_fading) || self.idle.is_dimming();
        let waits_for_screen = match self.render(output) {
            Ok(waits) => waits,
            Err(error) => {
                tracing::warn!("Could not draw {}: {error:#}", output.name());
                false
            }
        };
        self.set_frame(output, Frame::Waiting { again });
        self.note_locked_frame(output);
        self.capture(output);
        self.send_frame_callbacks(output);
        if !waits_for_screen {
            let refresh = output.current_mode().map_or(60_000, |mode| mode.refresh.max(1_000));
            let duration = Duration::from_secs_f64(1_000.0 / f64::from(refresh));
            let output = output.clone();
            let timer =
                self.events.insert_source(Timer::from_duration(duration), move |_, (), jamb| {
                    jamb.frame_shown(&output);
                    TimeoutAction::Drop
                });
            if let Err(error) = timer {
                tracing::error!("Could not start a timer: {error}");
            }
        }
    }

    /// Moves the pointer to a position, and its focus to the surface there.
    pub fn move_pointer(&mut self, to: Point<f64, Logical>) {
        let to = self.inside_outputs(to);
        self.point(to, self.milliseconds());
    }

    pub fn milliseconds(&self) -> u32 {
        self.clock.now().as_millis()
    }

    /// Moves the keyboard focus to the lock screen, the launcher or the panel, or without them to the focused window.
    pub fn focus_keyboard(&mut self) {
        let focused = || Some(&self.windows.get(&self.desk.focused()?)?.window);
        let window = if self.is_locked() {
            self.lock_focus()
        } else {
            self.overlay.as_ref().and_then(Overlay::window).or_else(focused)
        };
        let surface = window.and_then(|window| Some(window.toplevel()?.wl_surface().clone()));
        if self.keyboard.current_focus() != surface {
            let keyboard = self.keyboard.clone();
            let next = surface.as_ref();
            let is_left = |last: &WlSurface| next.is_none_or(|next| !is_same_app(last, next));
            self.left = keyboard.current_focus().filter(is_left);
            keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
        }
    }
}
