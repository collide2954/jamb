//! The memory of the installed programs that always run: the compositor, the bar, the notifications, and the program that
//! opens the dialogs for passwords.

use std::fs;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use crate::app::{App, WINDOW_FILE};
use crate::desktop::{BLUE, Desktop, GREEN, PATIENCE, Picture, RED};
use crate::{M, SUPER, rgba};

/// The most memory for all of them together, in megabytes.
const LIMIT: u64 = 200;

const WINDOWS: usize = 10;

/// CI runs without a graphics card, so the processor draws, and LLVM compiles the shaders for it. The driver for the
/// graphics of Intel has its own compiler, so a laptop does not need this memory.
const LLVM: &str = "/libLLVM";

/// The program for the dialogs. systemd starts it in a session, so the compositor does not.
struct Prompt(Child);

impl Drop for Prompt {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "It needs the installed packages, so packaging/installed.sh runs it"]
fn the_programs_that_always_run_stay_below_the_limit() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("picture.png");
    image::RgbaImage::from_pixel(3840, 2160, rgba(BLUE)).save(&path).unwrap();
    let mut desktop = Desktop::start_installed(1920, 1080, &format!("picture = {path:?}"));
    let started = |picture: &Picture| {
        // The bar covers the picture at the top.
        picture.pixel(960, 1070) == BLUE && picture.pixel(960, 10) != BLUE
    };
    assert_eq!(desktop.picture_with(started), None);

    let prompt = Prompt(Command::new("/usr/libexec/jamb-prompt").spawn().unwrap());

    // The notifications load their fonts for the first panel, and keep them.
    desktop.press(&[SUPER, M]);
    assert_eq!(desktop.picture_with(|picture| picture.pixel(1800, 100) != BLUE), None);
    desktop.press(&[SUPER, M]);
    assert_eq!(desktop.picture_with(|picture| picture.pixel(1800, 100) == BLUE), None);

    // Each window has half of the screen.
    let open = |number| {
        let color = if number == WINDOWS { GREEN } else { RED };
        App::open(&desktop, &format!("Window {number}"), color, (946, 1036))
    };
    let _apps: Vec<App> = (1..=WINDOWS).map(open).collect();
    assert_eq!(desktop.picture_with(|picture| picture.area_of(GREEN).is_some()), None);

    let used = settled(&desktop, &prompt);
    let names: Vec<&str> = used.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["jamb-bar", "jamb-compositor", "jamb-notifications", "jamb-prompt"]);
    let sum = used.iter().map(|(_, bytes)| bytes).sum::<u64>().div_ceil(1_000_000);
    let parts: Vec<String> =
        used.iter().map(|(name, bytes)| format!("{name} {}", bytes / 1_000_000)).collect();
    let report = format!("{sum} MB of {LIMIT} MB ({})", parts.join(", "));
    println!("{report}");
    assert!(sum <= LIMIT, "The programs that always run use {report}");
}

/// Measures all programs until their memory changes by less than a megabyte in a second.
fn settled(desktop: &Desktop, prompt: &Prompt) -> Vec<(String, u64)> {
    let measure = || -> Vec<(String, u64)> {
        let prompt = ("jamb-prompt".into(), prompt.0.id());
        let programs = desktop.programs().into_iter().chain([prompt]);
        programs.map(|(name, process)| (name, memory(process))).collect()
    };
    let sum = |used: &[(String, u64)]| used.iter().map(|(_, bytes)| bytes).sum::<u64>();
    let start = Instant::now();
    let mut last = measure();
    loop {
        thread::sleep(Duration::from_secs(1));
        let used = measure();
        if sum(&used).abs_diff(sum(&last)) < 1_000_000 {
            return used;
        }
        assert!(start.elapsed() < PATIENCE, "The memory does not settle: {last:?}, then {used:?}");
        last = used;
    }
}

/// Returns the memory of a process in bytes. Processes that share a page have an equal part of it each.
///
/// The buffers of the windows belong to the apps, so they do not count. Their copies for drawing do.
pub fn memory(process: u32) -> u64 {
    let maps = fs::read_to_string(format!("/proc/{process}/smaps")).unwrap();
    let mut counts = true;
    let mut kibibytes = 0;
    for line in maps.lines() {
        if let Some(size) = line.strip_prefix("Pss:") {
            let size: u64 = size.trim().strip_suffix(" kB").unwrap().parse().unwrap();
            kibibytes += if counts { size } else { 0 };
        } else if !line.starts_with(|letter: char| letter.is_ascii_uppercase()) {
            // The first line of a mapping starts with its address, and the names of its values with a capital letter.
            counts = !line.contains(LLVM) && !line.contains(WINDOW_FILE);
        }
    }
    kibibytes * 1024
}
