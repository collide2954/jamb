//! The display for X11 apps.
//!
//! The program `xwayland-satellite` shows their windows as windows of Wayland. It needs memory, so it starts only when
//! the first app connects.

use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{ErrorKind, Write};
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::{env, process, thread};

use anyhow::{Context, Result, ensure};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, bind, socket_with};
use smithay::backend::input::ButtonState;
use smithay::desktop::PopupManager;
use smithay::input::pointer::{ButtonEvent, MotionEvent};
use smithay::reexports::calloop::channel::{Event, Sender, channel};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Point, SERIAL_COUNTER};

use crate::input::BUTTON_LEFT;
use crate::session;
use crate::state::Jamb;

const PROGRAM: &str = "xwayland-satellite";

/// The folder in which an app looks for the socket of a display.
const FOLDER: &str = "/tmp/.X11-unix";

const NUMBERS: Range<u32> = 0..100;

#[derive(Debug)]
pub struct X11 {
    program: PathBuf,
    display: Display,
    /// The event source of the socket. It is off while the program runs.
    source: RegistrationToken,
    /// Reports the end of the program.
    ended: Sender<()>,
    /// The process of the program while it runs.
    process: Option<u32>,
}

impl X11 {
    /// Takes a free display, and waits for its first app.
    pub fn listen(events: &LoopHandle<'static, Jamb>) -> Result<Self> {
        let program = find(PROGRAM).context("xwayland-satellite is not installed")?;
        prepare_folder()?;
        let display = NUMBERS.into_iter().find_map(Display::take).context("No display is free")?;
        let socket = Generic::new(Arc::clone(&display.socket), Interest::READ, Mode::Level);
        let source = events.insert_source(socket, |_, _, jamb| Ok(jamb.start_x11()));
        let (ended, ends) = channel();
        let inserted = events.insert_source(ends, |event, (), jamb| {
            if matches!(event, Event::Msg(())) {
                jamb.wait_for_x11();
            }
        });
        inserted.map_err(|error| error.error)?;
        let source = source.map_err(|error| error.error)?;
        Ok(Self { program, display, source, ended, process: None })
    }

    /// Returns the value of `DISPLAY` for the apps.
    pub fn name(&self) -> String {
        format!(":{}", self.display.number)
    }

    fn run(&mut self, environment: &[(&'static str, String)]) -> Result<()> {
        let socket = Arc::clone(&self.display.socket);
        let mut command = Command::new(&self.program);
        command.arg(self.name()).args(["-listenfd", &socket.as_raw_fd().to_string()]);
        command.envs(environment.iter().cloned()).env_remove("DISPLAY").stdin(Stdio::null());
        #[expect(unsafe_code, reason = "The new process only changes a flag of its own socket")]
        unsafe {
            command.pre_exec(move || Ok(fcntl_setfd(&socket, FdFlags::empty())?));
        }
        let mut child = command.spawn()?;
        self.process = Some(child.id());
        let ended = self.ended.clone();
        thread::spawn(move || {
            session::report(&child.wait(), &command);
            let _ = ended.send(());
        });
        Ok(())
    }
}

impl Jamb {
    /// Starts the program for the app that has connected.
    fn start_x11(&mut self) -> PostAction {
        let Some(x11) = &mut self.x11 else {
            return PostAction::Remove;
        };
        match x11.run(&self.environment) {
            Ok(()) => PostAction::Disable,
            Err(error) => {
                tracing::warn!("Could not start {PROGRAM}: {error:#}");
                x11.display.refuse_waiting();
                PostAction::Continue
            }
        }
    }

    /// Waits for the next app after the end of the program.
    fn wait_for_x11(&mut self) {
        if let Some(x11) = &mut self.x11 {
            x11.process = None;
            // The program may have ended because of these apps, so they must not start it again and again.
            x11.display.refuse_waiting();
            if let Err(error) = self.events.enable(&x11.source) {
                tracing::error!("Could not wait for X11 apps: {error}");
            }
        }
    }
}

/// A distance that is larger than each screen.
const FAR: f64 = 100_000.0;

impl Jamb {
    /// Closes the menus of an X11 app after the keyboard focus has moved to another app.
    pub fn close_left_menus(&mut self) {
        if let Some(left) = self.left.take()
            && PopupManager::popups_for_surface(&left).next().is_some()
        {
            self.click_outside(left);
        }
    }

    /// Lets an X11 app see a click on another app or on the background, so that it closes its menus.
    ///
    /// The X server receives only the clicks on its own windows. So this sends one in the last corner of its screen,
    /// which a window never covers because of the gap at the edges.
    pub fn click_outside(&mut self, app: WlSurface) {
        let pointer = self.pointer.clone();
        if !self.is_x11(&app) || pointer.is_grabbed() {
            return;
        }
        let at = pointer.current_location();
        let time = self.milliseconds();
        let serial = || SERIAL_COUNTER.next_serial();
        let event = MotionEvent { location: at, serial: serial(), time };
        pointer.motion(self, Some((app, at - Point::from((FAR, FAR)))), &event);
        pointer.frame(self);
        for state in [ButtonState::Pressed, ButtonState::Released] {
            let event = ButtonEvent { button: BUTTON_LEFT, state, serial: serial(), time };
            pointer.button(self, &event);
            pointer.frame(self);
        }
        self.point(at, time);
    }

    fn is_x11(&self, surface: &WlSurface) -> bool {
        let process = self.x11.as_ref().and_then(|x11| x11.process);
        let client = self.display.get_client(surface.id()).ok();
        let owner = client.and_then(|client| client.get_credentials(&self.display).ok());
        process.is_some() && process == owner.and_then(|owner| owner.pid.try_into().ok())
    }
}

pub fn is_same_app(one: &WlSurface, other: &WlSurface) -> bool {
    one.id().same_client_as(&other.id())
}

/// A display with its files, which exist as long as the compositor runs.
#[derive(Debug)]
struct Display {
    number: u32,
    socket: Arc<UnixListener>,
    /// Only one program can hold this name, and the kernel releases it even after a crash. An app tries it before the
    /// file. It accepts no connection, because the file permissions of the socket do not protect it.
    _name: OwnedFd,
}

impl Display {
    /// Takes the display with this number if it is free.
    fn take(number: u32) -> Option<Self> {
        let path = socket_path(number);
        let name = reserve(&path)?;
        lock(number)?;
        let _ = fs::remove_file(&path);
        let socket = UnixListener::bind(&path).ok()?;
        fs::set_permissions(&path, Permissions::from_mode(0o600)).ok()?;
        socket.set_nonblocking(true).ok()?;
        Some(Self { number, socket: Arc::new(socket), _name: name })
    }

    /// Closes the connections that no program has accepted.
    fn refuse_waiting(&self) {
        while self.socket.accept().is_ok() {}
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let _ = fs::remove_file(socket_path(self.number));
        let _ = fs::remove_file(lock_path(self.number));
    }
}

fn socket_path(number: u32) -> String {
    format!("{FOLDER}/X{number}")
}

fn lock_path(number: u32) -> String {
    format!("/tmp/.X{number}-lock")
}

/// Takes the path as an abstract name, which is not a file.
fn reserve(path: &str) -> Option<OwnedFd> {
    let flags = SocketFlags::CLOEXEC;
    let socket = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None).ok()?;
    let name = SocketAddrUnix::new_abstract_name(path.as_bytes()).ok()?;
    bind(socket.as_fd(), &name).ok()?;
    Some(socket)
}

/// Creates the lock file of a display, unless the process in it still runs.
fn lock(number: u32) -> Option<()> {
    let path = lock_path(number);
    if let Ok(process) = fs::read_to_string(&path) {
        if Path::new("/proc").join(process.trim()).exists() {
            return None;
        }
        fs::remove_file(&path).ok()?;
    }
    let mut file = File::options().write(true).create_new(true).mode(0o444).open(&path).ok()?;
    writeln!(file, "{:>10}", process::id()).ok()
}

/// Creates the folder of the sockets if the system has not done so. Another user must not own it.
fn prepare_folder() -> Result<()> {
    let everyone = 0o1777;
    match DirBuilder::new().mode(everyone).create(FOLDER) {
        Ok(()) => fs::set_permissions(FOLDER, Permissions::from_mode(everyone))?,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error).context(FOLDER),
    }
    let folder = fs::symlink_metadata(FOLDER)?;
    let owners = [fs::metadata("/tmp")?.uid(), rustix::process::getuid().as_raw()];
    ensure!(folder.is_dir() && owners.contains(&folder.uid()), "{FOLDER} belongs to another user");
    Ok(())
}

/// Finds a program in the folders of `PATH`.
fn find(program: &str) -> Option<PathBuf> {
    let folders = env::var_os("PATH")?;
    env::split_paths(&folders).map(|folder| folder.join(program)).find(|path| path.is_file())
}
