//! Random input for the installed programs. It finds the faults that need two events at almost the same time.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use std::{env, iter};

use jamb_control::{Command, Panel, State};
use zbus::{Connection, block_on};

use crate::cards::show;
use crate::desktop::{BLUE, Desktop, PATIENCE};
use crate::memory::memory;
use crate::{BUTTON_LEFT, BUTTON_RIGHT, ESCAPE, SHIFT, SUPER, rgba};

const WIDTH: i32 = 1280;
const HEIGHT: i32 = 800;
const BUTTON_MIDDLE: u32 = 0x112;
const ENTER: u32 = 28;

/// The keys of the password `jamb`, which packaging/installed.sh gives to the user of the container.
const PASSWORD: [u32; 4] = [36, 30, 50, 48];

/// The keys of the shortcuts: H, J, K, L, the arrows, N, Space, Tab, /, M, Enter, D, and 1 to 9.
const SHORTCUTS: [u32; 24] =
    [35, 36, 37, 38, 103, 105, 106, 108, 49, 57, 15, 53, 50, 28, 32, 2, 3, 4, 5, 6, 7, 8, 9, 10];

/// Letters, Space, Backspace, Enter, Tab, the arrows and Escape.
const TYPED: [u32; 18] = [16, 17, 18, 30, 31, 32, 44, 45, 57, 14, 28, 15, 103, 108, 105, 106, 1, 1];

const MONITORS: [&str; 3] = ["HDMI-A-1", "DP-1", "eDP-1"];
const SIZES: [(i32, i32); 3] = [(1920, 1080), (800, 600), (640, 480)];

const ACTIONS: [&str; 7] =
    ["scheme", "mute", "volume up", "brightness down", "launcher", "windows", "keys"];

/// Apps that open quickly. Most of the dialogs close at a click.
const APPS: [&[&str]; 8] = [
    &["zenity", "--info", "--text=Hello"],
    &["zenity", "--question", "--text=Continue?"],
    &["zenity", "--entry", "--text=Name"],
    &["zenity", "--calendar"],
    &["zenity", "--color-selection"],
    &["zenity", "--list", "--column=City", "Kansas City", "Lawrence", "Topeka", "Wichita"],
    &["zenity", "--text-info", "--editable"],
    &["xterm", "-e", "cat"],
];

/// The most apps at the same time.
const MOST_APPS: usize = 7;

/// The programs that stay for the whole session.
const STAYING: [&str; 3] = ["jamb-bar", "jamb-compositor", "jamb-notifications"];

/// The most files that a program can keep open after the end of all apps, more than at the start.
const MORE_FILES: usize = 15;

/// The generator `SplitMix64`.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// Returns a number from 0 to one below the end.
    fn below(&mut self, end: i32) -> i32 {
        i32::try_from(self.next() % u64::try_from(end).unwrap()).unwrap()
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[usize::try_from(self.next()).unwrap() % items.len()]
    }
}

type Act = fn(&mut Session);

/// Each kind of action, with its part of all actions.
const ACTS: [(i32, Act); 20] = [
    (200, Session::point),
    (100, |session| session.click(BUTTON_LEFT)),
    (30, |session| session.click(BUTTON_RIGHT)),
    (20, |session| session.click(BUTTON_MIDDLE)),
    (60, Session::drag),
    (140, |session| session.shortcut(&[SUPER])),
    (50, |session| session.shortcut(&[SUPER, SHIFT])),
    (120, |session| {
        let key = session.random.pick(&TYPED);
        session.press(&[key]);
    }),
    // Closes the window.
    (10, |session| session.press(&[SUPER, 16])),
    (4, |session| session.press(&[SUPER, ESCAPE])),
    (40, Session::open_app),
    (10, Session::kill_app),
    (2, Session::kill_part),
    (8, Session::change_monitors),
    (6, |session| {
        let closed = session.random.below(2) == 0;
        session.send(&Command::Lid { closed });
    }),
    (20, |session| {
        let panel = session.random.pick(&Panel::ALL);
        let output = session.output();
        session.send(&Command::Panel { panel, output });
    }),
    (35, Session::use_window),
    (20, |session| {
        let workspace = u8::try_from(session.random.below(9) + 1).unwrap();
        let output = session.output();
        session.send(&Command::Show { output, workspace });
    }),
    (10, Session::notify),
    (5, |session| {
        let action = session.random.pick(&ACTIONS).into();
        session.send(&Command::Run { action });
    }),
];

/// One session of the installed desktop, from its start until a click or a key ends it.
struct Session {
    desktop: Desktop,
    random: Random,
    /// The list of all actions with their times.
    actions: File,
    start: Instant,
    number: u32,
    apps: Vec<Child>,
    monitors: Vec<&'static str>,
}

impl Session {
    fn send(&mut self, command: &Command) {
        self.note(&format!("{command:?}"));
        // The compositor refuses the command after its end. The loop of the session finds that.
        self.desktop.try_send(command);
    }

    fn note(&mut self, action: &str) {
        writeln!(self.actions, "{:9.3} {action}", self.start.elapsed().as_secs_f64()).unwrap();
    }

    fn press(&mut self, keys: &[u32]) {
        let down = keys.iter().map(|code| (*code, true));
        let up = keys.iter().rev().map(|code| (*code, false));
        for (code, pressed) in down.chain(up) {
            self.send(&Command::Key { code, pressed });
        }
    }

    fn shortcut(&mut self, held: &[u32]) {
        let key = self.random.pick(&SHORTCUTS);
        self.press(&[held, &[key]].concat());
    }

    /// Moves the pointer to any place, or often to an edge or the bar.
    fn point(&mut self) {
        let (x, y) = (self.random.below(WIDTH), self.random.below(HEIGHT));
        let x = self.random.pick(&[x, x, 5, WIDTH - 3]);
        let y = self.random.pick(&[y, y, 8, 45, HEIGHT - 3]);
        self.send(&Command::Pointer { x: f64::from(x), y: f64::from(y) });
    }

    fn click(&mut self, code: u32) {
        self.point();
        self.send(&Command::Button { code, pressed: true });
        thread::sleep(Duration::from_millis(self.random.pick(&[0, 10])));
        self.send(&Command::Button { code, pressed: false });
    }

    fn drag(&mut self) {
        let held = self.random.below(3) > 0;
        self.point();
        if held {
            self.send(&Command::Key { code: SUPER, pressed: true });
        }
        let code = self.random.pick(&[BUTTON_LEFT, BUTTON_LEFT, BUTTON_RIGHT]);
        self.send(&Command::Button { code, pressed: true });
        for _ in 0..=self.random.below(11) {
            self.point();
            thread::sleep(Duration::from_millis(4));
        }
        self.send(&Command::Button { code, pressed: false });
        if held {
            self.send(&Command::Key { code: SUPER, pressed: false });
        }
    }

    fn open_app(&mut self) {
        self.apps.retain_mut(|app| app.try_wait().unwrap().is_none());
        if self.apps.len() == MOST_APPS {
            return self.kill_app();
        }
        let app = self.random.pick(&APPS);
        let old = app[0] == "xterm" || self.random.below(3) == 0;
        let mut process = Process::new(app[0]);
        process.args(&app[1..]);
        if app[0] == "zenity" {
            let (width, height) = (self.random.below(1400) + 100, self.random.below(900) + 80);
            process.args([format!("--width={width}"), format!("--height={height}")]);
        }
        process
            .env("XDG_RUNTIME_DIR", self.desktop.socket(""))
            .env("WAYLAND_DISPLAY", "wayland-1")
            .env("DISPLAY", self.desktop.display())
            .env("GDK_BACKEND", if old { "x11" } else { "wayland" })
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        self.note(&format!("open {app:?} {}", if old { "for X11" } else { "" }));
        self.apps.push(process.spawn().unwrap());
    }

    fn kill_app(&mut self) {
        if self.apps.is_empty() {
            return;
        }
        let index = usize::try_from(self.random.next()).unwrap() % self.apps.len();
        let mut app = self.apps.swap_remove(index);
        self.note("kill an app");
        app.kill().unwrap();
        app.wait().unwrap();
    }

    /// Kills a program that the compositor starts again when it needs it.
    fn kill_part(&mut self) {
        let parts =
            ["jamb-lock", "jamb-lock", "jamb-launcher", "jamb-controls", "xwayland-satellite"];
        let part = self.random.pick(&parts);
        self.kill(part, |name| name == part);
    }

    fn kill(&mut self, note: &str, which: impl Fn(&str) -> bool) {
        for (_, process) in self.desktop.programs().iter().filter(|(name, _)| which(name)) {
            self.note(&format!("kill {note}"));
            let _ = Process::new("kill").args(["-KILL", &process.to_string()]).status();
        }
    }

    fn change_monitors(&mut self) {
        let name = self.random.pick(&MONITORS);
        let size = if let Some(index) = self.monitors.iter().position(|other| *other == name) {
            self.monitors.remove(index);
            None
        } else {
            self.monitors.push(name);
            Some(self.random.pick(&SIZES))
        };
        self.send(&Command::Monitor { name: name.into(), size });
    }

    /// Returns the name of an output, which can be gone already.
    fn output(&mut self) -> String {
        let outputs = self.desktop.latest().outputs;
        let index = usize::try_from(self.random.next()).unwrap() % outputs.len().max(1);
        outputs.get(index).map_or_else(String::new, |output| output.name.clone())
    }

    fn use_window(&mut self) {
        let windows: Vec<u64> = self.desktop.latest().windows.iter().map(|one| one.id).collect();
        if windows.is_empty() {
            return;
        }
        let id = self.random.pick(&windows);
        let hide = self.random.below(5) < 2;
        self.send(&if hide { Command::Hide { id } } else { Command::Focus { id } });
    }

    fn notify(&mut self) {
        let title = "A title ".repeat(self.random.pick(&[1, 20]));
        let number = self.random.pick(&[1, 1, 8]);
        self.note(&format!("show {number} notifications"));
        // The program can be busy, and the input must not wait for it.
        thread::spawn(move || {
            let bus = block_on(Connection::session()).unwrap();
            (0..number).for_each(|_| _ = show(&bus, &title));
        });
    }

    /// Types the password until the session is open, or until the compositor has ended.
    fn unlock(&mut self) {
        let start = Instant::now();
        while self.desktop.latest().locked && self.desktop.runs() {
            assert!(start.elapsed() < Duration::from_secs(90), "The password opens nothing");
            thread::sleep(Duration::from_secs(1));
            self.press(&[ESCAPE]);
            PASSWORD.into_iter().chain([ENTER]).for_each(|key| self.press(&[key]));
            let typed = Instant::now();
            while self.desktop.latest().locked && typed.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    /// Waits for a picture, or for the end of the compositor.
    fn check_picture(&mut self) {
        let path = self.desktop.request_picture();
        let start = Instant::now();
        while !path.exists() && self.desktop.runs() {
            assert!(start.elapsed() < PATIENCE, "The compositor draws nothing");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Fails if a program that stays is gone. Here, systemd does not start it again.
    fn check_programs(&mut self) {
        let programs = self.desktop.programs();
        let missing = STAYING.iter().find(|name| programs.iter().all(|(other, _)| other != *name));
        if missing.is_some() {
            // At the end of the session, the other programs can end before the compositor.
            thread::sleep(Duration::from_secs(1));
        }
        assert!(missing.is_none() || !self.desktop.runs(), "{} has ended", missing.unwrap());
    }

    /// Returns the megabytes and the open files of each program that stays.
    fn sizes(&self) -> Vec<(String, u64, usize)> {
        let programs = self.desktop.programs().into_iter();
        let staying = programs.filter(|(name, _)| STAYING.contains(&name.as_str()));
        let size = |(name, process)| {
            let files = fs::read_dir(format!("/proc/{process}/fd")).unwrap().count();
            (name, memory(process) / 1_000_000, files)
        };
        staying.map(size).collect()
    }

    /// Uses the desktop until this time. The result is false if the session ended before.
    fn use_until(&mut self, end: Instant) -> bool {
        let sum = ACTS.iter().map(|(weight, _)| weight).sum();
        let mut picture = Instant::now();
        let mut report = Instant::now();
        let mut locked: Option<Instant> = None;
        while Instant::now() < end && self.desktop.runs() {
            let mut left = self.random.below(sum);
            let chosen = ACTS.iter().find(|(weight, _)| {
                left -= weight;
                left < 0
            });
            chosen.unwrap().1(self);
            self.number += 1;
            thread::sleep(Duration::from_millis(self.random.pick(&[0, 0, 3, 20, 50])));

            locked = self.desktop.latest().locked.then(|| locked.unwrap_or_else(Instant::now));
            let patience = Duration::from_secs(self.random.pick(&[3, 8, 15]));
            if locked.is_some_and(|since| since.elapsed() > patience) {
                self.unlock();
            }
            if picture.elapsed() > Duration::from_secs(10) {
                self.check_picture();
                self.check_programs();
                picture = Instant::now();
            }
            if report.elapsed() > Duration::from_mins(1) && self.desktop.runs() {
                let windows = self.desktop.latest().windows.len();
                println!("{} actions, {windows} windows, {:?}", self.number, self.sizes());
                report = Instant::now();
            }
        }
        self.desktop.runs()
    }

    /// Ends all apps and checks that nothing of them stays.
    fn clean_up(&mut self, before: &[(String, u64, usize)]) {
        self.unlock();
        while !self.apps.is_empty() {
            self.kill_app();
        }
        self.send(&Command::Lid { closed: false });
        for name in std::mem::take(&mut self.monitors) {
            self.send(&Command::Monitor { name: name.into(), size: None });
        }
        // The launcher has also opened apps. The compositor starts its other programs again.
        self.kill("the rest", |name| !STAYING.contains(&name));
        let State { panel, .. } = self.desktop.wait(|state| state.windows.is_empty());
        if let Some(open) = panel {
            self.send(&Command::Panel { panel: open.panel, output: open.output });
        }
        // The first card is below the right end of the bar.
        let empty = self.desktop.picture_with(|picture| picture.pixel(1180, 60) == BLUE);
        assert_eq!(empty, None, "Something stays on the screen");

        self.check_programs();
        let after = self.sizes();
        println!("{} actions, and after the end of all apps {after:?}", self.number);
        for ((name, _, first), (_, _, last)) in iter::zip(before, &after) {
            assert!(*last <= first + MORE_FILES, "{name} had {first} open files, and now {last}");
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for app in &mut self.apps {
            let _ = app.kill();
            let _ = app.wait();
        }
    }
}

fn number(variable: &str) -> u64 {
    env::var(variable).map_or(1, |value| value.parse().unwrap())
}

/// Returns the last lines of a file.
fn tail(path: &Path, lines: usize) -> String {
    let text = String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Returns the lines about a crash of a program of Jamb.
///
/// `xwayland-satellite` 0.8.3 also crashes, at a click on a window that has just closed. Only its messages have a path that
/// starts with `src/`, because the programs of Jamb are in `crates/` and their libraries have complete paths.
fn crashes(log: &Path) -> Vec<String> {
    let text = String::from_utf8_lossy(&fs::read(log).unwrap()).into_owned();
    let lines = text.lines().filter(|line| line.contains("panicked at"));
    lines.filter(|line| !line.contains("panicked at src/")).map(Into::into).collect()
}

#[test]
#[ignore = "It needs the installed packages, so packaging/installed.sh runs it"]
fn random_input_breaks_nothing() {
    let (seed, minutes) = (number("JAMB_SEED"), number("JAMB_MINUTES"));
    let folder: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("random-{seed}"));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let background = folder.join("picture.png");
    image::RgbaImage::from_pixel(1280, 800, rgba(BLUE)).save(&background).unwrap();
    let appearance = format!("picture = {background:?}");
    let end = Instant::now() + Duration::from_mins(minutes);
    println!("Seed {seed} for {minutes} min, with the actions and the messages in {folder:?}");

    // A click in the panel for the power can end the session. The next one then starts with another seed.
    for session in 0.. {
        let (actions, log) =
            (folder.join(format!("actions-{session}")), folder.join(format!("log-{session}")));
        let mut session = Session {
            desktop: Desktop::start_installed_with_log(
                (1280, 800),
                &appearance,
                File::create(&log).unwrap(),
                &[],
            ),
            random: Random(seed + session * 1000),
            actions: File::create(&actions).unwrap(),
            start: Instant::now(),
            number: 0,
            apps: Vec::new(),
            monitors: Vec::new(),
        };
        thread::sleep(Duration::from_secs(3));
        let before = session.sizes();
        let completed = session.use_until(end);
        if completed {
            session.clean_up(&before);
        } else {
            let well = session.desktop.ended();
            let last = tail(&actions, 40);
            assert!(well, "The compositor crashed: {}\nafter\n{last}", tail(&log, 20));
        }
        assert_eq!(crashes(&log), Vec::<String>::new());
        if completed {
            return;
        }
    }
}
