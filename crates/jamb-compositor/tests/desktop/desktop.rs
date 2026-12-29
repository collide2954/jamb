//! A headless compositor with a control connection.

use std::fs::{self, File};
use std::io::BufReader;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use jamb_control::{Command, Sender, State, connect_to};
use tempfile::TempDir;

pub type Color = [u8; 3];
pub const RED: Color = [0xe0, 0x10, 0x20];
pub const GREEN: Color = [0x10, 0xc0, 0x30];
pub const BLUE: Color = [0x20, 0x30, 0xd0];

pub const PATIENCE: Duration = Duration::from_secs(20);

const INSTALLED: &str = "/usr/bin/jamb-compositor";

/// The flag `O_NONBLOCK` of Linux.
const NONBLOCK: i32 = 0o4000;

pub struct Desktop {
    process: Child,
    folder: TempDir,
    sender: Sender,
    states: Receiver<State>,
    state: Option<State>,
}

impl Desktop {
    pub fn start(width: u32, height: u32) -> Self {
        Self::start_with(width, height, "", "")
    }

    /// Starts the compositor with the content of its two settings files.
    pub fn start_with(width: u32, height: u32, appearance: &str, compositor: &str) -> Self {
        let mut process = Process::new(env!("CARGO_BIN_EXE_jamb-compositor"));
        process.env("JAMB_BAR", "none").env("JAMB_NOTIFICATIONS", "none");
        Self::run(process, (width, height), appearance, compositor)
    }

    /// Starts the compositor with a session bus.
    pub fn start_on(bus: &str) -> Self {
        let mut process = Process::new(env!("CARGO_BIN_EXE_jamb-compositor"));
        process.env("JAMB_BAR", "none").env("JAMB_NOTIFICATIONS", "none");
        process.env("DBUS_SESSION_BUS_ADDRESS", bus);
        Self::run(process, (800, 600), "", "")
    }

    /// Starts the installed compositor with the installed bar and notifications.
    pub fn start_installed(width: u32, height: u32, appearance: &str) -> Self {
        Self::run(Process::new(INSTALLED), (width, height), appearance, "")
    }

    /// Starts the installed desktop with a file for the messages of all its programs, which also get the variables.
    pub fn start_installed_with_log(
        size: (u32, u32),
        appearance: &str,
        log: File,
        variables: &[(&str, &str)],
    ) -> Self {
        let mut process = Process::new(INSTALLED);
        process.envs(variables.iter().copied());
        // A click on Power off must not reach the computer.
        process.env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/dev/null");
        process.stdout(log.try_clone().unwrap()).stderr(log);
        Self::run(process, size, appearance, "")
    }

    fn run(
        process: Process,
        (width, height): (u32, u32),
        appearance: &str,
        compositor: &str,
    ) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let settings = folder.path().join("config/jamb");
        fs::create_dir_all(&settings).unwrap();
        fs::write(settings.join("appearance.toml"), appearance).unwrap();
        fs::write(settings.join("compositor.toml"), compositor).unwrap();
        let (process, sender, states) = Self::launch(process, folder.path(), (width, height));
        let mut desktop = Self { process, folder, sender, states, state: None };
        desktop.wait(|state| !state.outputs.is_empty());
        desktop
    }

    /// Kills the compositor and starts it again, as the script of the session does after a crash.
    pub fn crash(&mut self, width: u32, height: u32) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
        let mut process = Process::new(env!("CARGO_BIN_EXE_jamb-compositor"));
        process.env("JAMB_BAR", "none").env("JAMB_NOTIFICATIONS", "none").arg("--again");
        (self.process, self.sender, self.states) =
            Self::launch(process, self.folder.path(), (width, height));
        self.state = None;
        self.wait(|state| !state.outputs.is_empty());
    }

    /// Installs an app that only writes its start to the file `NAME-started`.
    pub fn install(&self, name: &str) {
        let folder = self.folder.path().join("data/applications");
        fs::create_dir_all(&folder).unwrap();
        let file = self.folder.path().join(format!("{name}-started"));
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec=sh -c \"echo start >> {}\"\n",
            file.display()
        );
        fs::write(folder.join(format!("{name}.desktop")), entry).unwrap();
    }

    fn launch(
        mut process: Process,
        folder: &Path,
        (width, height): (u32, u32),
    ) -> (Child, Sender, Receiver<State>) {
        // The installed compositor has the other programs of Jamb.
        if process.get_program() != INSTALLED {
            process
                // The tests open the window of the launcher themselves.
                .env("JAMB_LAUNCHER", "/usr/bin/true")
                .env(
                    "JAMB_CONTROLS",
                    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/desktop/panel.sh"),
                )
                // The program for the lock screen waits for the test, which opens its window.
                .env("JAMB_LOCK", concat!(env!("CARGO_MANIFEST_DIR"), "/tests/desktop/lock.sh"));
        }
        let process = process
            .args(["--headless", &format!("{width}x{height}")])
            .env("XDG_RUNTIME_DIR", folder)
            .env("XDG_CONFIG_HOME", folder.join("config"))
            .env("XDG_DATA_HOME", folder.join("data"))
            .env("JAMB_TEST", folder)
            // A test must not change the volume of the computer.
            .env("PATH", concat!(env!("CARGO_MANIFEST_DIR"), "/tests/desktop/bin:/usr/bin:/bin"))
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let control = folder.join("jamb-wayland-1/control");
        let start = Instant::now();
        let (sender, states) = loop {
            if let Ok(connection) = connect_to(&control) {
                break connection;
            }
            assert!(start.elapsed() < PATIENCE, "The compositor did not start");
            thread::sleep(Duration::from_millis(5));
        };
        let (forward, received) = channel();
        thread::spawn(move || {
            for state in states.map_while(Result::ok) {
                if forward.send(state).is_err() {
                    return;
                }
            }
        });
        (process, sender, received)
    }

    /// Returns the name and the process of the compositor and of each component that it has started, by name.
    pub fn programs(&self) -> Vec<(String, u32)> {
        let compositor = self.process.id();
        let children = format!("/proc/{compositor}/task/{compositor}/children");
        let children = fs::read_to_string(children).unwrap_or_default();
        let children = children.split_whitespace().map(|process| process.parse().unwrap());
        // A component can end at any time.
        let named = |process: u32| {
            let program = fs::read_link(format!("/proc/{process}/exe")).ok()?;
            Some((program.file_name()?.to_string_lossy().into_owned(), process))
        };
        let mut programs: Vec<(String, u32)> =
            std::iter::once(compositor).chain(children).filter_map(named).collect();
        programs.sort();
        programs
    }

    /// Returns the display for X11 apps. Its lock file has the process of the compositor.
    pub fn display(&self) -> String {
        let process = self.process.id().to_string();
        let owns = |number: &u32| {
            fs::read_to_string(format!("/tmp/.X{number}-lock"))
                .is_ok_and(|owner| owner.trim() == process)
        };
        format!(":{}", (0..100).find(owns).unwrap())
    }

    pub fn socket(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// Waits for a state and returns it.
    pub fn wait(&mut self, expected: impl Fn(&State) -> bool) -> State {
        let end = Instant::now() + PATIENCE;
        loop {
            if let Some(state) = self.state.as_ref().filter(|state| expected(state)) {
                return state.clone();
            }
            let left = end.saturating_duration_since(Instant::now());
            match self.states.recv_timeout(left) {
                Ok(state) => self.state = Some(state),
                Err(error) => panic!("{error}, and the last state is {:#?}", self.state),
            }
        }
    }

    /// Returns the last state without a wait.
    pub fn latest(&mut self) -> State {
        if let Some(state) = self.states.try_iter().last() {
            self.state = Some(state);
        }
        self.state.clone().unwrap()
    }

    /// The result is false after the end of the compositor.
    pub fn try_send(&mut self, command: &Command) -> bool {
        self.sender.send(command).is_ok()
    }

    pub fn runs(&mut self) -> bool {
        self.process.try_wait().unwrap().is_none()
    }

    pub fn send(&mut self, command: &Command) {
        self.sender.send(command).unwrap();
    }

    pub fn key(&mut self, code: u32, pressed: bool) {
        self.send(&Command::Key { code, pressed });
    }

    /// Presses the keys in this order and releases them.
    pub fn press(&mut self, codes: &[u32]) {
        for code in codes {
            self.key(*code, true);
        }
        for code in codes.iter().rev() {
            self.key(*code, false);
        }
    }

    pub fn pointer(&mut self, x: i32, y: i32) {
        self.send(&Command::Pointer { x: f64::from(x), y: f64::from(y) });
    }

    pub fn button(&mut self, code: u32, pressed: bool) {
        self.send(&Command::Button { code, pressed });
    }

    pub fn click(&mut self, code: u32) {
        self.button(code, true);
        self.button(code, false);
    }

    /// Waits until a file of the test has this text.
    pub fn wait_for_file(&self, name: &str, text: &str) {
        let start = Instant::now();
        let read = || fs::read_to_string(self.folder.path().join(name)).unwrap_or_default();
        while read() != text {
            assert!(start.elapsed() < PATIENCE, "{name} has {:?} instead of {text:?}", read());
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until a file contains a text.
    pub fn wait_for_text(&self, name: &str, text: &str) {
        let path = self.folder.path().join(name);
        let start = Instant::now();
        while !fs::read_to_string(&path).is_ok_and(|content| content.contains(text)) {
            assert!(start.elapsed() < PATIENCE, "{name} does not contain {text}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until the compositor has started the lock screen this many times.
    pub fn wait_for_lock_screens(&self, number: usize) {
        let start = Instant::now();
        let path = self.folder.path().join("lock-screens");
        while fs::read_to_string(&path).unwrap_or_default().lines().count() < number {
            assert!(start.elapsed() < PATIENCE, "The lock screen did not start");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Lets the program of the lock screen write a text and end.
    pub fn end_lock_screen(&self, text: &str) {
        fs::write(self.folder.path().join("lock-input"), text).unwrap();
    }

    /// Connects a monitor at the right of the others, or disconnects it without a size.
    pub fn monitor(&mut self, name: &str, size: Option<(i32, i32)>) {
        self.send(&Command::Monitor { name: name.into(), size });
        self.wait(|state| state.outputs.iter().any(|output| output.name == name) == size.is_some());
    }

    /// Requests a picture of the next frame, and returns its path before the frame exists.
    pub fn request_picture(&mut self) -> PathBuf {
        self.request_picture_of(None)
    }

    fn request_picture_of(&mut self, output: Option<&str>) -> PathBuf {
        let path = self.folder.path().join("picture.png");
        let _ = fs::remove_file(&path);
        self.send(&Command::Picture { path: path.clone(), output: output.map(Into::into) });
        path
    }

    pub fn picture(&mut self) -> Picture {
        self.picture_of(None)
    }

    /// Takes a picture of a monitor, of the first one without a name.
    pub fn picture_of(&mut self, output: Option<&str>) -> Picture {
        let path = self.request_picture_of(output);
        let start = Instant::now();
        while !path.exists() {
            assert!(start.elapsed() < PATIENCE, "The compositor wrote no picture");
            thread::sleep(Duration::from_millis(5));
        }
        Picture::read(&path)
    }

    /// Waits for a picture. If it does not come, the result is the last one.
    pub fn picture_with(&mut self, expected: impl Fn(&Picture) -> bool) -> Option<Picture> {
        self.picture_of_with(None, expected)
    }

    /// Waits for a picture of a monitor. If it does not come, the result is the last one.
    pub fn picture_of_with(
        &mut self,
        output: Option<&str>,
        expected: impl Fn(&Picture) -> bool,
    ) -> Option<Picture> {
        let start = Instant::now();
        loop {
            let picture = self.picture_of(output);
            if expected(&picture) {
                return None;
            }
            if start.elapsed() > PATIENCE {
                return Some(picture);
            }
        }
    }

    /// Waits for the end of the compositor. The result is true if it reports success.
    pub fn ended(&mut self) -> bool {
        self.process.wait().unwrap().success()
    }
}

/// Returns the processes that another one has started.
pub fn children(process: u32) -> Vec<u32> {
    let threads = fs::read_dir(format!("/proc/{process}/task")).unwrap();
    let lists = threads.map(|thread| fs::read_to_string(thread.unwrap().path().join("children")));
    let lists: Vec<String> = lists.map(Result::unwrap).collect();
    lists.iter().flat_map(|list| list.split_whitespace()).map(|id| id.parse().unwrap()).collect()
}

/// Waits for the end of a process.
pub fn wait_for_end(process: u32) {
    let start = Instant::now();
    // A process that has ended without a wait by its parent lacks a memory map.
    let runs =
        || fs::read_to_string(format!("/proc/{process}/maps")).is_ok_and(|map| !map.is_empty());
    while runs() {
        assert!(start.elapsed() < PATIENCE, "Process {process} still runs");
        thread::sleep(Duration::from_millis(5));
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        // The program of the lock screen ends with its input. Without a reader, this does not wait for one.
        let input = self.folder.path().join("lock-input");
        let _ = File::options().write(true).custom_flags(NONBLOCK).open(input);
    }
}

#[derive(PartialEq)]
pub struct Picture {
    width: usize,
    pixels: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let areas = [RED, GREEN, BLUE].map(|color| self.area_of(color));
        write!(f, "a picture with red, green and blue at {areas:?}")
    }
}

impl Picture {
    fn read(path: &Path) -> Self {
        let mut reader =
            png::Decoder::new(BufReader::new(File::open(path).unwrap())).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        Self { width: info.width as usize, pixels }
    }

    pub fn pixel(&self, x: usize, y: usize) -> Color {
        let start = (y * self.width + x) * 4;
        [self.pixels[start], self.pixels[start + 1], self.pixels[start + 2]]
    }

    /// Returns the smallest rectangle with all pixels of a color, as x, y, width and height.
    pub fn area_of(&self, color: Color) -> Option<(usize, usize, usize, usize)> {
        let found = self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel[..3] == color);
        let places: Vec<(usize, usize)> =
            found.map(|(index, _)| (index % self.width, index / self.width)).collect();
        let (left, right) =
            (places.iter().map(|at| at.0).min()?, places.iter().map(|at| at.0).max()?);
        let (top, bottom) = (places.first()?.1, places.last()?.1);
        Some((left, top, right - left + 1, bottom - top + 1))
    }
}
