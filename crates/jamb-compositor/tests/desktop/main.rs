//! Runs the headless compositor with real Wayland clients.
#![expect(clippy::unwrap_used, reason = "A test ends at the first unexpected result")]

mod app;
mod cards;
mod clipboard;
mod desktop;
mod memory;
mod monitors;
mod notices;
mod random;
mod viewer;
mod x11;

use std::path::Path;
use std::time::Duration;
use std::{fs, thread};

use app::{App, Event};
use desktop::{BLUE, Desktop, GREEN, RED};
use jamb_control::{CARD, Command, Device, LEVEL, Level, PROMPT, Panel, SHARE, Scheme, Sharing};
use rustix::process::{Pid, Signal, kill_process};
use viewer::Viewer;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::FailureReason;
use x11::Old;

const ESCAPE: u32 = 1;
const CAPS_LOCK: u32 = 58;
const DIGIT_1: u32 = 2;
const DIGIT_2: u32 = 3;
const Q: u32 = 16;
const A: u32 = 30;
const D: u32 = 32;
const J: u32 = 36;
const K: u32 = 37;
const SHIFT: u32 = 42;
const N: u32 = 49;
const SPACE: u32 = 57;
const M: u32 = 50;
const UP: u32 = 103;
const LEFT: u32 = 105;
const RIGHT: u32 = 106;
const DOWN: u32 = 108;
const MUTE: u32 = 113;
const VOLUME_DOWN: u32 = 114;
const VOLUME_UP: u32 = 115;
const SUPER: u32 = 125;
const MICROPHONE_MUTE: u32 = 248;

/// The line around the focused window.
const ACCENT: [u8; 3] = [0x35, 0x84, 0xe4];

const BUTTON_LEFT: u32 = 0x110;
const BUTTON_RIGHT: u32 = 0x111;

#[test]
fn a_window_opens_below_the_bar_with_its_own_size() {
    let mut desktop = Desktop::start(800, 600);
    let _app = App::open(&desktop, "Notes", RED, (300, 200));
    let state = desktop.wait(|state| state.windows.len() == 1);
    assert_eq!(state.windows[0].title, "Notes");
    assert_eq!(state.windows[0].app_id, "org.example.Notes");
    assert!(state.windows[0].focused);

    // The gap of 8 pixels is below the bar of 26 pixels.
    let picture = desktop.picture();
    assert_eq!(picture.area_of(RED), Some((9, 35, 300, 200)));
}

#[test]
fn a_second_window_opens_in_the_free_area() {
    let mut desktop = Desktop::start(800, 600);
    let _first = App::open(&desktop, "First", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    let _second = App::open(&desktop, "Second", GREEN, (300, 200));
    let state = desktop.wait(|state| state.windows.len() == 2);
    assert!(state.windows[1].focused);
    let picture = desktop.picture();
    assert_eq!(picture.area_of(RED), Some((9, 35, 300, 200)));
    // The area below the first window is larger than the one at its right.
    assert_eq!(picture.area_of(GREEN), Some((9, 245, 300, 200)));
}

#[test]
fn the_arrow_keys_place_the_window() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);

    desktop.press(&[SUPER, LEFT]);
    app.wait(|event| matches!(event, Event::Size(386, _)));
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(RED) == Some((9, 35, 386, 556))),
        None
    );

    desktop.press(&[SUPER, UP]);
    desktop.press(&[SUPER, UP]);
    app.wait(|event| matches!(event, Event::Size(782, 556)));
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(RED) == Some((9, 35, 782, 556))),
        None
    );

    desktop.press(&[SUPER, DOWN]);
    app.wait(|event| matches!(event, Event::Size(300, 200)));
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(RED) == Some((9, 35, 300, 200))),
        None
    );
}

#[test]
fn a_workspace_shows_only_its_windows() {
    let mut desktop = Desktop::start(800, 600);
    let _app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);

    desktop.press(&[SUPER, DIGIT_2]);
    desktop.wait(|state| state.outputs[0].workspace == 2 && !state.windows[0].focused);
    assert_eq!(desktop.picture().area_of(RED), None);

    desktop.press(&[SUPER, DIGIT_1]);
    desktop.press(&[SUPER, SHIFT, DIGIT_2]);
    desktop.wait(|state| state.outputs[0].workspace == 1 && state.windows[0].workspace == 2);
    assert_eq!(desktop.picture().area_of(RED), None);
}

#[test]
fn a_hidden_window_comes_back_with_the_focus() {
    let mut desktop = Desktop::start(800, 600);
    let _app = App::open(&desktop, "Notes", RED, (300, 200));
    let id = desktop.wait(|state| state.windows.len() == 1).windows[0].id;

    desktop.press(&[SUPER, N]);
    desktop.wait(|state| state.windows[0].hidden && !state.windows[0].focused);
    assert_eq!(desktop.picture().area_of(RED), None);

    desktop.send(&Command::Focus { id });
    desktop.wait(|state| !state.windows[0].hidden && state.windows[0].focused);
    assert_eq!(desktop.picture().area_of(RED), Some((9, 35, 300, 200)));
}

#[test]
fn keys_reach_the_focused_app_and_shortcuts_do_not() {
    let mut desktop = Desktop::start(800, 600);
    let mut upper = App::open(&desktop, "Upper", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    let mut lower = App::open(&desktop, "Lower", GREEN, (300, 200));
    desktop.wait(|state| state.windows.len() == 2);

    desktop.press(&[SUPER, K]);
    desktop.wait(|state| state.windows[0].focused);
    desktop.press(&[A]);
    upper.wait(|event| *event == Event::Key(A, true));
    upper.wait(|event| *event == Event::Key(A, false));

    desktop.press(&[SUPER, J]);
    desktop.wait(|state| state.windows[1].focused);
    desktop.press(&[A]);
    lower.wait(|event| *event == Event::Key(A, true));
    for app in [&upper, &lower] {
        assert!(!app.events.iter().any(|event| matches!(event, Event::Key(J | K, _))));
    }
}

#[test]
fn a_click_focuses_the_window_below_the_pointer() {
    let mut desktop = Desktop::start(800, 600);
    let mut upper = App::open(&desktop, "Upper", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    let _lower = App::open(&desktop, "Lower", GREEN, (300, 200));
    desktop.wait(|state| state.windows.len() == 2);

    desktop.pointer(100, 100);
    desktop.click(BUTTON_LEFT);
    desktop.wait(|state| state.windows[0].focused);
    upper.wait(|event| *event == Event::Button(BUTTON_LEFT, true));
}

#[test]
fn super_and_a_button_move_and_resize() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);

    desktop.key(SUPER, true);
    desktop.pointer(100, 100);
    desktop.button(BUTTON_LEFT, true);
    desktop.pointer(200, 150);
    desktop.button(BUTTON_LEFT, false);
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(RED) == Some((109, 85, 300, 200))),
        None
    );

    // The pointer is in the upper left quarter, so the lower right corner stays in its place.
    desktop.pointer(150, 100);
    desktop.button(BUTTON_RIGHT, true);
    desktop.pointer(130, 90);
    desktop.button(BUTTON_RIGHT, false);
    desktop.key(SUPER, false);
    app.wait(|event| *event == Event::Size(320, 210));
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(RED) == Some((89, 75, 320, 210))),
        None
    );
    assert!(!app.events.iter().any(|event| matches!(event, Event::Button(..))));
}

#[test]
fn the_edge_of_a_window_resizes_it() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.pointer(310, 130);
    desktop.button(BUTTON_LEFT, true);
    desktop.pointer(360, 130);
    desktop.button(BUTTON_LEFT, false);
    app.wait(|event| *event == Event::Size(350, 200));
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(RED) == Some((9, 35, 350, 200))),
        None
    );
}

#[test]
fn an_app_that_reads_no_events_does_not_stop_the_desktop() {
    let mut desktop = Desktop::start(800, 600);
    let _app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.pointer(310, 130);
    desktop.button(BUTTON_LEFT, true);
    for x in 310..400 {
        desktop.pointer(x, 130);
    }
    desktop.button(BUTTON_LEFT, false);
    desktop.press(&[SUPER, DIGIT_2]);
    desktop.wait(|state| state.outputs[0].workspace == 2);
    assert_eq!(desktop.picture().area_of(RED), None);
}

/// Opens a window, and presses and releases a button in it.
fn clicked(desktop: &mut Desktop) -> App {
    let mut app = App::open(desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.pointer(100, 100);
    desktop.click(BUTTON_LEFT);
    app.wait(|event| *event == Event::Button(BUTTON_LEFT, true));
    app
}

#[test]
fn eight_pixels_are_free_on_each_side_of_a_window() {
    let mut desktop = Desktop::start(800, 600);
    let _bar = App::open_component(&desktop, "HEADLESS-1", BLUE);
    let mut left = App::open(&desktop, "Left", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.press(&[SUPER, LEFT]);
    left.wait(|event| *event == Event::Size(386, 556));
    let mut right = App::open(&desktop, "Right", GREEN, (300, 200));
    desktop.wait(|state| state.windows.len() == 2);
    desktop.press(&[SUPER, RIGHT]);
    right.wait(|event| *event == Event::Size(386, 556));
    let placed = |picture: &desktop::Picture| {
        picture.area_of(RED) == Some((9, 35, 386, 556))
            && picture.area_of(GREEN) == Some((405, 35, 386, 556))
    };
    assert_eq!(desktop.picture_with(placed), None);

    // The right window has the focus. The lines are the only parts between the windows and the free space.
    let picture = desktop.picture();
    assert_eq!(picture.area_of(ACCENT), Some((404, 34, 388, 558)));
    let line = picture.pixel(8, 300);
    assert_eq!(line, picture.pixel(395, 300));
    assert_eq!((line, line), (picture.pixel(200, 34), picture.pixel(200, 591)));
    for free in (0..8).chain(396..404).chain(792..800) {
        assert!(![line, ACCENT, RED, GREEN].contains(&picture.pixel(free, 300)), "{free}");
    }
}

#[test]
fn a_window_has_round_corners_and_a_shadow() {
    let mut desktop = Desktop::start(400, 300);
    let background = desktop.picture().pixel(300, 250);
    let _app = App::open(&desktop, "Notes", RED, (200, 100));
    let whole = |picture: &desktop::Picture| picture.area_of(RED) == Some((9, 35, 200, 100));
    assert_eq!(desktop.picture_with(whole), None);
    let picture = desktop.picture();

    // Each corner is cut in the same way.
    for (x, y) in [(9, 35), (208, 35), (9, 134), (208, 134)] {
        let (inward, down) = (if x == 9 { 1 } else { -1 }, if y == 35 { 1 } else { -1 });
        let at = |steps: isize| picture.pixel(along(x, steps * inward), along(y, steps * down));
        assert!(at(0) != RED && at(1) != RED, "{x} {y}");
        assert_eq!(at(4), RED, "{x} {y}");
    }

    // The shadow ends before 20 pixels, and it is strongest beside the window.
    let light = |y: usize| picture.pixel(100, y).iter().map(|part| u32::from(*part)).sum::<u32>();
    let below: Vec<u32> = (136..160).map(light).collect();
    assert!(below.is_sorted(), "{below:?}");
    assert!(below[0] < below[8], "{below:?}");
    assert_eq!(picture.pixel(100, 156), background);
}

fn along(at: usize, steps: isize) -> usize {
    at.saturating_add_signed(steps)
}

#[test]
fn a_moved_window_leaves_nothing_behind() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    let background = desktop.picture().pixel(700, 500);
    desktop.press(&[SUPER, RIGHT]);
    app.wait(|event| *event == Event::Size(386, 556));
    let moved = |picture: &desktop::Picture| picture.area_of(RED) == Some((405, 35, 386, 556));
    assert_eq!(desktop.picture_with(moved), None);
    let picture = desktop.picture();
    let changed = (0..380).flat_map(|x| (0..600).map(move |y| (x, y)));
    let changed: Vec<_> = changed.filter(|(x, y)| picture.pixel(*x, *y) != background).collect();
    assert!(changed.is_empty(), "{:?}", &changed[..changed.len().min(5)]);
}

#[test]
fn the_shadow_of_an_app_does_not_cover_the_line() {
    let mut desktop = Desktop::start(800, 600);
    let _app = App::open_with_shadow(&desktop, RED, BLUE);
    desktop.wait(|state| state.windows.len() == 1);
    let picture = desktop.picture();
    assert_eq!(picture.area_of(RED), Some((9, 35, 300, 200)));
    assert_eq!(picture.area_of(BLUE), None);
    assert_eq!(picture.area_of(ACCENT), Some((8, 34, 302, 202)));
}

#[test]
fn a_menu_takes_the_keyboard_and_returns_it() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = clicked(&mut desktop);
    // The menu extends beyond the right side of the window.
    app.open_menu(Some(GREEN), 250, 40);
    assert_eq!(app.events.iter().filter_map(focus).next_back(), Some(false));
    let expected = |picture: &desktop::Picture| picture.area_of(GREEN) == Some((260, 76, 100, 80));
    assert_eq!(desktop.picture_with(expected), None);

    // The focus returns at once, and not with the next key.
    app.close_menu();
    app.wait(|event| *event == Event::Focus(true));
    assert_eq!(desktop.picture_with(|picture| picture.area_of(GREEN).is_none()), None);
}

#[test]
fn a_menu_that_was_never_drawn_returns_the_keyboard() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = clicked(&mut desktop);
    app.open_menu(None, 50, 40);
    app.close_menu();
    desktop.press(&[A]);
    app.wait(|event| *event == Event::Key(A, true));
    assert_eq!(app.events.iter().filter_map(focus).next_back(), Some(true));
}

#[test]
fn a_menu_stays_on_the_screen() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = clicked(&mut desktop);
    desktop.press(&[SUPER, DOWN]);
    // The menu would end below the lower edge of the screen.
    desktop.press(&[SUPER, LEFT]);
    app.wait(|event| *event == Event::Size(386, 556));
    app.open_menu(Some(GREEN), 50, 495);
    let expected = |picture: &desktop::Picture| {
        picture.area_of(GREEN).is_some_and(|(_, y, w, h)| (w, h) == (100, 80) && y + h <= 600)
    };
    assert_eq!(desktop.picture_with(expected), None);
}

fn focus(event: &Event) -> Option<bool> {
    match event {
        Event::Focus(focused) => Some(*focused),
        _ => None,
    }
}

#[test]
fn the_window_closes_by_request_and_the_focus_returns() {
    let mut desktop = Desktop::start(800, 600);
    let _first = App::open(&desktop, "First", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    let mut second = App::open(&desktop, "Second", GREEN, (300, 200));
    desktop.wait(|state| state.windows.len() == 2);
    desktop.press(&[SUPER, Q]);
    second.wait(|event| *event == Event::Close);
    drop(second);
    let state = desktop.wait(|state| state.windows.len() == 1);
    assert!(state.windows[0].focused);
    assert_eq!(desktop.picture().area_of(GREEN), None);
}

#[test]
fn a_component_window_is_a_bar_over_the_full_width() {
    let mut desktop = Desktop::start(800, 600);
    let bar = App::open_component(&desktop, "HEADLESS-1", BLUE);
    assert_eq!(bar.events, [Event::Size(800, 26)]);
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(BLUE) == Some((0, 0, 800, 26))),
        None
    );

    // The bar is not a window of the desktop, and a maximized window does not cover it.
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    let state = desktop.wait(|state| !state.windows.is_empty());
    assert_eq!(state.windows.len(), 1);
    desktop.press(&[SUPER, UP]);
    app.wait(|event| *event == Event::Size(782, 556));
    let expected = |picture: &desktop::Picture| {
        picture.area_of(RED) == Some((9, 35, 782, 556))
            && picture.area_of(BLUE) == Some((0, 0, 800, 26))
    };
    assert_eq!(desktop.picture_with(expected), None);
}

#[test]
fn the_dark_scheme_changes_the_desktop() {
    let light = Desktop::start(400, 300).picture().pixel(200, 200);
    let mut dark = Desktop::start_with(400, 300, "scheme = \"dark\"", "");
    assert_eq!(dark.wait(|_| true).scheme, Scheme::Dark);
    assert_eq!((light, dark.picture().pixel(200, 200)), ([0xd3, 0xd3, 0xd6], [0x17, 0x17, 0x19]));
}

#[test]
fn the_scheme_changes_for_all_programs_and_stays() {
    let mut desktop = Desktop::start_with(400, 300, "# Mine\nmotion = false", "");
    let _app = App::open(&desktop, "Notes", RED, (100, 100));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.press(&[SUPER, D]);
    desktop.wait(|state| state.scheme == Scheme::Dark);
    let dark = |picture: &desktop::Picture| picture.pixel(200, 200) == [0x17, 0x17, 0x19];
    assert_eq!(desktop.picture_with(dark), None);
    desktop
        .wait_for_file("config/jamb/appearance.toml", "scheme = \"dark\"\n# Mine\nmotion = false");
    let set = "set org.gnome.desktop.interface color-scheme";
    desktop.wait_for_file("gsettings", &format!("{set} prefer-dark\n"));

    // The panel does this, and stays open.
    desktop.send(&Command::Run { action: "power".into() });
    desktop.send(&Command::Scheme { scheme: Scheme::Light });
    assert!(desktop.wait(|state| state.scheme == Scheme::Light).panel.is_some());
    desktop
        .wait_for_file("config/jamb/appearance.toml", "scheme = \"light\"\n# Mine\nmotion = false");
    desktop.wait_for_file("gsettings", &format!("{set} prefer-dark\n{set} default\n"));
}

#[test]
fn a_larger_scale_keeps_the_places() {
    let mut desktop = Desktop::start_with(1000, 750, "", "scale = 1.25");
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.press(&[SUPER, UP]);
    app.wait(|event| *event == Event::Size(782, 556));
    let expected = |picture: &desktop::Picture| {
        // The window is 782 pixels wide at (9, 35), which is 977.5 pixels at (11.25, 43.75) at this scale.
        picture.area_of(RED).is_some_and(|(x, y, w, _)| {
            (11..=12).contains(&x) && (43..=44).contains(&y) && (977..=978).contains(&w)
        })
    };
    assert_eq!(desktop.picture_with(expected), None);
}

#[test]
fn the_shortcut_ends_the_session() {
    let mut desktop = Desktop::start(400, 300);
    desktop.press(&[SUPER, SHIFT, ESCAPE]);
    assert!(desktop.ended());
}

/// Opens an app and then the launcher, whose key is still pressed at that time.
fn with_launcher() -> (Desktop, App, App) {
    let mut desktop = Desktop::start(800, 600);
    let app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.press(&[SUPER, SPACE]);
    desktop.press(&[A]);
    let launcher = App::open_launcher(&desktop, GREEN, (640, 120));
    (desktop, app, launcher)
}

fn has_key(app: &App, code: u32) -> bool {
    app.events.iter().any(|event| matches!(event, Event::Key(key, _) if *key == code))
}

#[test]
fn the_launcher_takes_the_keys_also_before_it_appears() {
    let (mut desktop, mut app, mut launcher) = with_launcher();
    launcher.wait(|event| *event == Event::Key(A, true));
    launcher.wait(|event| *event == Event::Key(A, false));
    let shown = |picture: &desktop::Picture| picture.area_of(GREEN) == Some((80, 35, 640, 120));
    assert_eq!(desktop.picture_with(shown), None);
    assert_eq!(desktop.wait(|_| true).windows.len(), 1);

    desktop.press(&[SUPER, SPACE]);
    launcher.wait(|event| *event == Event::Close);
    assert_eq!(desktop.picture().area_of(GREEN), None);
    desktop.press(&[J]);
    app.wait(|event| *event == Event::Key(J, false));
    assert!(!has_key(&app, A) && !has_key(&launcher, J) && !has_key(&launcher, SPACE));
}

#[test]
fn a_click_beside_the_launcher_closes_it() {
    let (mut desktop, mut app, mut launcher) = with_launcher();
    launcher.wait(|event| *event == Event::Key(A, false));
    desktop.pointer(400, 100);
    desktop.click(BUTTON_LEFT);
    launcher.wait(|event| *event == Event::Button(BUTTON_LEFT, false));
    assert!(!launcher.events.contains(&Event::Close));

    desktop.pointer(50, 200);
    desktop.click(BUTTON_LEFT);
    launcher.wait(|event| *event == Event::Close);
    app.wait(|event| *event == Event::Button(BUTTON_LEFT, false));
    desktop.press(&[J]);
    app.wait(|event| *event == Event::Key(J, false));
}

#[test]
fn the_keyboard_returns_after_the_end_of_the_launcher() {
    let (mut desktop, mut app, mut launcher) = with_launcher();
    launcher.wait(|event| *event == Event::Key(A, false));
    drop(launcher);
    app.wait(|event| *event == Event::Focus(false));
    app.wait(|event| *event == Event::Focus(true));
    desktop.press(&[J]);
    app.wait(|event| *event == Event::Key(J, false));
}

#[test]
fn the_keys_for_a_missing_launcher_reach_no_window() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    app.wait(|event| *event == Event::Focus(true));
    desktop.press(&[SUPER, SPACE]);
    desktop.press(&[A]);
    app.wait(|event| *event == Event::Focus(false));
    app.wait(|event| *event == Event::Focus(true));
    desktop.press(&[J]);
    app.wait(|event| *event == Event::Key(J, false));
    assert!(!has_key(&app, A));
}

#[test]
fn the_launcher_closes_an_open_menu() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = clicked(&mut desktop);
    app.open_menu(Some(BLUE), 50, 40);
    desktop.press(&[SUPER, SPACE]);
    desktop.press(&[A]);
    let mut launcher = App::open_launcher(&desktop, GREEN, (640, 120));
    launcher.wait(|event| *event == Event::Key(A, false));
    assert!(!has_key(&app, A));
}

#[test]
fn a_component_runs_actions_and_starts_apps() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    let state = desktop.wait(|state| state.windows.len() == 1);
    assert_eq!(state.recent, [state.windows[0].id]);
    let close = state.actions.iter().find(|action| action.action == "close").unwrap();
    assert_eq!(
        (close.name.as_str(), &close.keys[..]),
        ("Close the window", &["Super+Q".into()][..])
    );

    desktop.send(&Command::Run { action: "dance".into() });
    desktop.send(&Command::Run { action: "place left".into() });
    app.wait(|event| *event == Event::Size(386, 556));

    let file = desktop.socket("started by a component");
    let program = vec!["touch".into(), file.to_str().unwrap().into()];
    desktop.send(&Command::Start {
        app: "org.example.Touch".into(),
        name: "Touch".into(),
        program,
    });
    let start = std::time::Instant::now();
    while !file.exists() {
        assert!(start.elapsed().as_secs() < 20, "The app did not start");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_notification_reports_an_app_that_does_not_open() {
    let notices = notices::listen();
    let mut desktop = Desktop::start_on(&notices.address());
    let start = |script: &str| {
        let program = ["sh", "-c", script].map(str::to_owned).to_vec();
        Command::Start { app: "editor".into(), name: "Editor".into(), program }
    };
    desktop.send(&start("echo 'editor: <input> is not a tty' >&2; exit 1"));
    let title = "Could not open Editor".to_owned();
    // The text has no markup.
    let text = "editor: &lt;input&gt; is not a tty".to_owned();
    assert_eq!(notices.next(), (title.clone(), text));

    // An app that ends without an error is not worth a notification.
    desktop.send(&start("echo 'a warning' >&2"));
    let program = vec!["/usr/bin/a-missing-editor".into()];
    desktop.send(&Command::Start { app: "editor".into(), name: "Editor".into(), program });
    assert_eq!(notices.next(), (title, "No such file or directory".into()));

    // An app with a window did open, also if it ends with an error.
    let end = desktop.socket("the end of the app");
    desktop.send(&start(&format!("until [ -e '{}' ]; do sleep 0.05; done; exit 1", end.display())));
    let _app = App::open(&desktop, "Editor", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    fs::write(end, "").unwrap();
    thread::sleep(Duration::from_millis(700));
    assert!(notices.is_empty());
}

/// Opens an app and then a panel by a command of the bar.
fn with_panel() -> (Desktop, App, App) {
    use jamb_control::OpenPanel;
    let mut desktop = Desktop::start(800, 600);
    let app = App::open(&desktop, "Notes", RED, (300, 200));
    let state = desktop.wait(|state| state.windows.len() == 1);
    let output = state.outputs[0].name.clone();
    desktop.send(&Command::Panel { panel: Panel::Clock, output: output.clone() });
    let open = OpenPanel { panel: Panel::Clock, output };
    desktop.wait(|state| state.panel.as_ref() == Some(&open));
    let panel = App::open_part(&desktop, Panel::Clock.app_id(), GREEN, (360, 300));
    (desktop, app, panel)
}

#[test]
fn a_panel_opens_below_the_bar_at_the_right() {
    let (mut desktop, mut app, mut panel) = with_panel();
    let shown = |picture: &desktop::Picture| picture.area_of(GREEN) == Some((431, 35, 360, 300));
    assert_eq!(desktop.picture_with(shown), None);
    desktop.press(&[A]);
    panel.wait(|event| *event == Event::Key(A, false));

    desktop.press(&[SUPER, M]);
    panel.wait(|event| *event == Event::Close);
    desktop.wait(|state| state.panel.is_none());
    desktop.press(&[J]);
    app.wait(|event| *event == Event::Key(J, false));
    assert!(!has_key(&app, A) && !has_key(&panel, J));
}

#[test]
fn a_panel_closes_after_a_click_beside_it_but_not_on_the_bar() {
    let (mut desktop, _app, mut panel) = with_panel();
    let output = desktop.wait(|_| true).outputs[0].name.clone();
    let mut bar = App::open_component(&desktop, &output, BLUE);
    let drawn = |picture: &desktop::Picture| picture.area_of(BLUE) == Some((0, 0, 800, 26));
    assert_eq!(desktop.picture_with(drawn), None);
    desktop.press(&[A]);
    panel.wait(|event| *event == Event::Key(A, false));

    desktop.pointer(700, 10);
    desktop.click(BUTTON_LEFT);
    bar.wait(|event| *event == Event::Button(BUTTON_LEFT, false));
    assert!(desktop.wait(|_| true).panel.is_some());

    desktop.pointer(50, 400);
    desktop.click(BUTTON_LEFT);
    panel.wait(|event| *event == Event::Close);
    desktop.wait(|state| state.panel.is_none());
}

#[test]
fn a_command_that_leaves_the_panel_closes_it() {
    let (mut desktop, _app, mut panel) = with_panel();
    let id = desktop.wait(|_| true).windows[0].id;
    let mail = jamb_control::Unread { app: "Mail".into(), count: 3 };
    desktop.send(&Command::Unread { apps: vec![mail.clone()] });
    assert!(desktop.wait(|state| state.unread == [mail.clone()]).panel.is_some());
    desktop.send(&Command::Focus { id });
    panel.wait(|event| *event == Event::Close);
    desktop.wait(|state| state.panel.is_none());
}

#[test]
fn a_panel_that_does_not_appear_gives_the_keys_back() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.press(&[SUPER, M]);
    desktop.wait(|state| state.panel.is_some());
    desktop.wait(|state| state.panel.is_none());
    desktop.press(&[J]);
    app.wait(|event| *event == Event::Key(J, false));
}

#[test]
fn each_panel_starts_its_program_and_takes_only_its_own_window() {
    let mut desktop = Desktop::start(800, 600);
    let output = desktop.wait(|_| true).outputs[0].name.clone();
    let sound = Command::Panel { panel: Panel::Sound, output };
    desktop.send(&sound);
    desktop.wait(|state| state.panel.as_ref().is_some_and(|open| open.panel == Panel::Sound));
    desktop.wait_for_file("panel", "sound\n");

    // The next panel is open before the window of the first one is there.
    desktop.send(&Command::Run { action: "power".into() });
    desktop.wait(|state| state.panel.as_ref().is_some_and(|open| open.panel == Panel::Power));
    desktop.wait_for_file("panel", "sound\npower\n");
    let late = App::open_part(&desktop, Panel::Sound.app_id(), RED, (360, 200));
    assert_eq!(late.events.last(), Some(&Event::Close));
    let mut power = App::open_part(&desktop, Panel::Power.app_id(), GREEN, (360, 300));
    let shown = |picture: &desktop::Picture| picture.area_of(GREEN) == Some((431, 35, 360, 300));
    assert_eq!(desktop.picture_with(shown), None);

    desktop.press(&[A]);
    power.wait(|event| *event == Event::Key(A, false));
    desktop.send(&sound);
    power.wait(|event| *event == Event::Close);
}

#[test]
fn cards_are_below_each_other_and_leave_the_keyboard_alone() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    app.wait(|event| *event == Event::Focus(true));
    let first = App::open_part(&desktop, CARD, GREEN, (360, 60));
    let one = |picture: &desktop::Picture| picture.area_of(GREEN) == Some((431, 35, 360, 60));
    assert_eq!(desktop.picture_with(one), None);
    let mut second = App::open_part(&desktop, CARD, BLUE, (360, 80));
    // The gap of 8 pixels is between the lines of the cards.
    let two = |picture: &desktop::Picture| picture.area_of(BLUE) == Some((431, 105, 360, 80));
    assert_eq!(desktop.picture_with(two), None);

    desktop.pointer(500, 120);
    desktop.click(BUTTON_LEFT);
    second.wait(|event| *event == Event::Button(BUTTON_LEFT, false));
    desktop.press(&[J]);
    app.wait(|event| *event == Event::Key(J, false));

    // The second card moves below the pointer when the first one ends.
    desktop.pointer(500, 60);
    drop(first);
    let moved = |picture: &desktop::Picture| picture.area_of(BLUE) == Some((431, 35, 360, 80));
    assert_eq!(desktop.picture_with(moved), None);
    second.events.clear();
    desktop.click(BUTTON_LEFT);
    second.wait(|event| *event == Event::Button(BUTTON_LEFT, false));
    desktop.wait(|state| state.windows.len() == 1);
}

const fn level(of: Device, percent: u8, muted: bool) -> Level {
    Level { of, percent, muted }
}

#[test]
fn the_volume_keys_change_the_volume_and_show_it_for_a_moment() {
    let mut desktop = Desktop::start(800, 600);
    let app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.press(&[VOLUME_UP]);
    desktop.wait(|state| state.level == Some(level(Device::Sound, 45, false)));
    desktop.press(&[MUTE]);
    desktop.wait(|state| state.level == Some(level(Device::Sound, 45, true)));
    desktop.press(&[VOLUME_DOWN]);
    desktop.wait(|state| state.level == Some(level(Device::Sound, 40, true)));
    // The key for more also ends the silence.
    desktop.press(&[VOLUME_UP]);
    desktop.wait(|state| state.level == Some(level(Device::Sound, 45, false)));
    desktop.press(&[MICROPHONE_MUTE]);
    desktop.wait(|state| state.level == Some(level(Device::Microphone, 42, true)));
    desktop.wait(|state| state.level.is_none());
    for code in [VOLUME_UP, VOLUME_DOWN, MUTE, MICROPHONE_MUTE] {
        assert!(!has_key(&app, code));
    }
}

#[test]
fn a_held_volume_key_repeats_until_its_release() {
    let mut desktop = Desktop::start(800, 600);
    desktop.key(VOLUME_DOWN, true);
    desktop.wait(|state| state.level == Some(level(Device::Sound, 20, false)));
    desktop.key(VOLUME_DOWN, false);
    desktop.wait(|state| state.level.is_none());
    // One more change can be on its way at the release.
    desktop.press(&[MUTE]);
    let shown = desktop.wait(|state| state.level.is_some()).level.unwrap();
    assert!((15..=20).contains(&shown.percent), "{shown:?}");
}

#[test]
fn the_volume_keys_also_work_on_the_lock_screen() {
    let mut desktop = Desktop::start(800, 600);
    let screen = lock(&mut desktop);
    desktop.press(&[VOLUME_UP]);
    let state = desktop.wait(|state| state.level.is_some());
    assert_eq!((state.level, state.locked), (Some(level(Device::Sound, 45, false)), true));
    assert!(!has_key(&screen, VOLUME_UP));

    // The compositor draws no other window on the lock screen, also not this one.
    let _card = App::open_part(&desktop, LEVEL, RED, (240, 40));
    let covered = |picture: &desktop::Picture| picture.area_of(GREEN) == Some((0, 0, 800, 600));
    assert_eq!(desktop.picture_with(covered), None);
}

#[test]
fn the_card_with_a_level_is_at_the_lower_edge_and_takes_no_click() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    // The window fills the screen.
    desktop.press(&[SUPER, UP]);
    app.wait(|event| matches!(event, Event::Size(782, 556)));
    let _notification = App::open_part(&desktop, CARD, BLUE, (200, 60));
    let _card = App::open_part(&desktop, LEVEL, GREEN, (240, 40));
    let shown = |picture: &desktop::Picture| {
        picture.area_of(GREEN) == Some((280, 551, 240, 40))
            && picture.area_of(BLUE) == Some((591, 35, 200, 60))
    };
    assert_eq!(desktop.picture_with(shown), None);

    desktop.pointer(400, 570);
    desktop.click(BUTTON_LEFT);
    app.wait(|event| *event == Event::Button(BUTTON_LEFT, false));
    assert!(desktop.wait(|_| true).windows[0].focused);
}

/// Locks the session and shows a lock screen in green.
fn lock(desktop: &mut Desktop) -> App {
    desktop.press(&[SUPER, ESCAPE]);
    desktop.wait(|state| state.locked);
    desktop.wait_for_lock_screens(1);
    App::open_lock(desktop, GREEN)
}

#[test]
fn a_session_comes_back_after_a_crash() {
    let mut desktop = Desktop::start(800, 600);
    desktop.install("org.example.Notes");
    let mut notes = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.press(&[SUPER, UP]);
    notes.wait(|event| matches!(event, Event::Size(782, 556)));
    let _maps = App::open(&desktop, "Maps", BLUE, (200, 100));
    desktop.wait(|state| state.windows.len() == 2);
    desktop.wait_for_text("jamb-session.toml", "org.example.Maps");

    // The session is locked from the start, and the app of a window starts again.
    desktop.crash(800, 600);
    assert!(desktop.wait(|_| true).locked);
    desktop.wait_for_text("org.example.Notes-started", "start");

    // The windows have their places again, also when they open in another order.
    let _maps = App::open(&desktop, "Maps", BLUE, (200, 100));
    let mut notes = App::open(&desktop, "Notes", RED, (300, 200));
    notes.wait(|event| matches!(event, Event::Size(782, 556)));
    let state = desktop.wait(|state| state.windows.len() == 2);
    assert!(state.locked);
    let maps = state.windows.iter().find(|window| window.app_id == "org.example.Maps").unwrap();
    assert_eq!(state.recent.first(), Some(&maps.id));

    // A window without an earlier one opens above them as usual.
    let _more = App::open(&desktop, "Notes", GREEN, (300, 200));
    let state = desktop.wait(|state| state.windows.len() == 3);
    assert_eq!(state.recent.first(), state.windows.last().map(|window| &window.id));
}

#[test]
fn a_locked_session_shows_only_the_lock_screen() {
    let mut desktop = Desktop::start(800, 600);
    let _bar = App::open_component(&desktop, "HEADLESS-1", BLUE);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    app.wait(|event| *event == Event::Focus(true));

    // Nothing of the session is visible, also before the lock screen has drawn anything.
    desktop.press(&[SUPER, ESCAPE]);
    desktop.wait(|state| state.locked);
    app.wait(|event| *event == Event::Focus(false));
    let empty = |picture: &desktop::Picture| {
        [RED, BLUE, ACCENT].iter().all(|color| picture.area_of(*color).is_none())
    };
    assert_eq!(desktop.picture_with(empty), None);

    desktop.wait_for_lock_screens(1);
    let mut screen = App::open_lock(&desktop, GREEN);
    let whole = |picture: &desktop::Picture| picture.area_of(GREEN) == Some((0, 0, 800, 600));
    assert_eq!(desktop.picture_with(whole), None);

    // All input goes to the lock screen, and no shortcut works.
    screen.wait(|event| *event == Event::Focus(true));
    desktop.press(&[A]);
    screen.wait(|event| *event == Event::Key(A, false));
    desktop.press(&[SUPER, Q]);
    screen.wait(|event| *event == Event::Key(Q, false));
    desktop.pointer(100, 100);
    desktop.click(BUTTON_LEFT);
    screen.wait(|event| *event == Event::Button(BUTTON_LEFT, false));

    // The lock screen can warn about Caps Lock.
    desktop.press(&[CAPS_LOCK]);
    desktop.wait(|state| state.caps_lock);
    desktop.press(&[CAPS_LOCK]);
    desktop.wait(|state| !state.caps_lock);

    desktop.end_lock_screen("unlock\n");
    desktop.wait(|state| !state.locked);
    app.events.clear();
    app.wait(|event| *event == Event::Focus(true));
    screen.wait(|event| *event == Event::Close);
    let back = |picture: &desktop::Picture| picture.area_of(RED) == Some((9, 35, 300, 200));
    assert_eq!(desktop.picture_with(back), None);
    assert!(!app.events.iter().any(|event| matches!(event, Event::Key(..) | Event::Close)));
}

#[test]
fn a_crash_of_the_lock_screen_does_not_unlock() {
    let mut desktop = Desktop::start_with(800, 600, "motion = false", "");
    let _app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    let screen = lock(&mut desktop);
    // It ends without a word, then with others, and its window disappears.
    drop(screen);
    for (number, text) in [(2, ""), (3, "Unlock\nunlock me\n unlock\n"), (4, "unlock ")] {
        desktop.end_lock_screen(text);
        desktop.wait_for_lock_screens(number);
        assert!(desktop.wait(|_| true).locked);
        assert_eq!(desktop.picture().area_of(RED), None);
    }

    let mut screen = App::open_lock(&desktop, GREEN);
    screen.wait(|event| *event == Event::Focus(true));
    desktop.end_lock_screen("unlock\n");
    desktop.wait(|state| !state.locked);
}

#[test]
fn no_program_acts_on_a_locked_session() {
    let mut desktop = Desktop::start_with(800, 600, "motion = false", "");
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    let mut screen = lock(&mut desktop);
    screen.wait(|event| *event == Event::Focus(true));
    let before = desktop.wait(|state| state.locked);

    let id = before.windows[0].id;
    for command in [
        Command::Run { action: "close".into() },
        Command::Run { action: "log out".into() },
        Command::Run { action: "launcher".into() },
        Command::Hide { id },
        Command::Show { output: "HEADLESS-1".into(), workspace: 4 },
        Command::Panel { panel: Panel::Clock, output: "HEADLESS-1".into() },
        Command::Panel { panel: Panel::Power, output: "HEADLESS-1".into() },
        Command::Scheme { scheme: Scheme::Dark },
        Command::Awake { awake: true },
        Command::Start {
            app: "test".into(),
            name: "Test".into(),
            program: vec!["/usr/bin/false".into()],
        },
    ] {
        desktop.send(&command);
    }
    // A new window, a card, a panel and the launcher stay below it.
    let _late = App::open(&desktop, "Late", BLUE, (300, 200));
    let _card = App::open_part(&desktop, CARD, BLUE, (300, 60));
    desktop.press(&[J]);
    screen.wait(|event| *event == Event::Key(J, false));
    desktop.wait(|state| state.windows.len() == 2);
    let picture = desktop.picture();
    assert_eq!(picture.area_of(GREEN), Some((0, 0, 800, 600)));

    desktop.end_lock_screen("unlock\n");
    let after = desktop.wait(|state| !state.locked);
    assert_eq!((after.outputs, after.panel), (before.outputs, None));
    assert_eq!((after.scheme, after.awake), (Scheme::Light, false));
    assert!(after.windows.iter().all(|window| !window.hidden));
    desktop.press(&[A]);
    drop(screen);
    app.connected();
}

#[test]
fn a_menu_and_the_launcher_end_with_the_lock() {
    let mut desktop = Desktop::start_with(800, 600, "motion = false", "");
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.pointer(100, 100);
    desktop.click(BUTTON_LEFT);
    app.wait(|event| *event == Event::Button(BUTTON_LEFT, false));
    app.open_menu(Some(BLUE), 50, 50);
    let mut screen = lock(&mut desktop);
    screen.wait(|event| *event == Event::Focus(true));
    desktop.press(&[A]);
    screen.wait(|event| *event == Event::Key(A, false));
    assert!(!app.events.contains(&Event::Key(A, true)));
    assert_eq!(desktop.picture().area_of(BLUE), None);
    desktop.end_lock_screen("unlock\n");
    desktop.wait(|state| !state.locked);
    app.close_menu();

    // The launcher is open, and then the action comes from it.
    desktop.press(&[SUPER, SPACE]);
    let mut launcher = App::open_launcher(&desktop, BLUE, (400, 100));
    launcher.wait(|event| *event == Event::Focus(true));
    desktop.send(&Command::Run { action: "lock".into() });
    desktop.wait(|state| state.locked);
    launcher.wait(|event| *event == Event::Close);
}

#[test]
fn a_lock_screen_without_a_lock_has_no_window() {
    let mut desktop = Desktop::start(800, 600);
    let mut fake = App::open_lock(&desktop, GREEN);
    assert_eq!(fake.events.last(), Some(&Event::Close));
    // The program would wait for a size and never end.
    fake.wait(|event| matches!(event, Event::Size(..)));
    assert_eq!(desktop.picture().area_of(GREEN), None);
}

#[test]
fn a_lock_screen_for_a_monitor_that_is_gone_does_not_hang() {
    let mut desktop = Desktop::start(800, 600);
    desktop.press(&[SUPER, ESCAPE]);
    desktop.wait(|state| state.locked);
    desktop.wait_for_lock_screens(1);
    // The program has one process for all monitors, and waits for the size of each window.
    let _gone = App::open_lock_on(&desktop, "HDMI-A-1", BLUE);
    let mut lock = App::open_lock(&desktop, GREEN);
    lock.wait(|event| *event == Event::Focus(true));
    assert_eq!(desktop.picture().area_of(BLUE), None);
}

#[test]
fn a_launcher_that_comes_too_late_closes() {
    let desktop = Desktop::start(800, 600);
    let mut launcher = App::open_launcher(&desktop, GREEN, (200, 100));
    assert_eq!(launcher.events.last(), Some(&Event::Close));
    launcher.wait(|event| matches!(event, Event::Size(..)));
}

#[test]
fn a_screen_without_input_dims_locks_and_turns_off() {
    let idle = "[idle]\ndim = 0.005\nlock = 0.03\noff = 0.01";
    let mut desktop = Desktop::start_with(800, 600, "", idle);
    // The dimmed screen has less than half of its light. The pointer never covers this place.
    let light = |picture: &desktop::Picture| u32::from(picture.pixel(600, 450)[0]);
    let before = light(&desktop.picture());
    assert!(desktop.picture_with(|picture| light(picture) * 2 < before).is_none());
    desktop.pointer(100, 100);
    assert_eq!(light(&desktop.picture()), before);

    desktop.wait(|state| state.locked);
    let _screen = App::open_lock(&desktop, GREEN);
    // The first frame after the next input has the picture.
    thread::sleep(Duration::from_millis(1000));
    let path = desktop.request_picture();
    thread::sleep(Duration::from_millis(300));
    assert!(!path.exists());
    desktop.pointer(200, 100);
    thread::sleep(Duration::from_millis(300));
    assert!(path.exists());
    desktop.pointer(201, 100);
    assert!(desktop.picture().area_of(GREEN).is_some());
}

#[test]
fn a_video_keeps_the_screen_on_until_its_window_is_hidden() {
    let idle = "[idle]\ndim = 0\nlock = 0.01";
    let mut desktop = Desktop::start_with(800, 600, "motion = false", idle);
    let mut app = App::open(&desktop, "Video", RED, (300, 200));
    app.keep_screen_on();
    thread::sleep(Duration::from_millis(1500));
    assert!(!desktop.wait(|_| true).locked);
    desktop.press(&[SUPER, N]);
    desktop.wait(|state| state.locked);
}

#[test]
fn the_user_can_keep_the_screen_on() {
    let idle = "[idle]\ndim = 0\nlock = 0.01";
    let mut desktop = Desktop::start_with(800, 600, "motion = false", idle);
    desktop.send(&Command::Awake { awake: true });
    desktop.wait(|state| state.awake);
    thread::sleep(Duration::from_millis(1500));
    assert!(!desktop.wait(|_| true).locked);
    desktop.send(&Command::Awake { awake: false });
    desktop.wait(|state| state.locked);
}

#[test]
fn only_a_component_can_capture() {
    let desktop = Desktop::start(800, 600);
    let app = Viewer::connect(&desktop, "wayland-1");
    let component = Viewer::connect(&desktop, "jamb-wayland-1/components");
    assert!(app.sees("wl_shm") && component.sees("wl_shm"));
    for name in ["ext_image_copy", "ext_output_image", "ext_foreign_toplevel"] {
        assert!(!app.sees(name), "An app sees {name}");
        assert!(component.sees(name), "A component does not see {name}");
    }
}

#[test]
fn a_shared_screen_follows_its_changes() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    let mut viewer = Viewer::screen(&desktop, false);
    desktop.wait(|state| state.sharing == Some(Sharing::Screen));
    assert_eq!(viewer.size(), (800, 600));
    let capture = viewer.picture();
    assert_eq!(capture.damage, (0, 0, 800, 600));
    assert_eq!(capture.pixel(100, 100), RED);
    assert_eq!(capture.pixel(700, 500), desktop.picture().pixel(700, 500));
    viewer.nothing_changes();

    app.paint(GREEN);
    // The request before still waits, and gets the change.
    let capture = viewer.result(Duration::from_secs(5)).unwrap();
    assert_eq!(capture.pixel(100, 100), GREEN);
    assert_eq!(capture.damage, (9, 35, 300, 200));

    viewer.end();
    desktop.wait(|state| state.sharing.is_none());
}

#[test]
fn the_pointer_is_in_a_picture_only_by_request() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.pointer(150, 150);
    app.show_cursor(BLUE);
    let mut without = Viewer::screen(&desktop, false);
    let mut screen = Viewer::screen(&desktop, true);
    let mut window = Viewer::window(&desktop, "Notes", true);
    let left = 150 - app::HOTSPOT;
    assert_eq!(without.picture().area_of(BLUE), None);
    assert_eq!(screen.picture().area_of(BLUE), Some((left, left, 16, 16)));
    // The window is at 9 and 35.
    assert_eq!(window.picture().area_of(BLUE), Some((left - 9, left - 35, 16, 16)));

    // A movement changes only a picture with the pointer.
    without.nothing_changes();
    screen.request();
    window.request();
    desktop.pointer(600, 400);
    let patience = Duration::from_secs(5);
    assert_eq!(screen.result(patience).unwrap().area_of(RED), Some((9, 35, 300, 200)));
    assert_eq!(window.result(patience).unwrap().area_of(BLUE), None);
    assert!(without.result(Duration::from_millis(400)).is_none());
}

#[test]
fn a_shared_window_is_alone_in_its_picture() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    let _other = App::open(&desktop, "Other", BLUE, (700, 500));
    let mut viewer = Viewer::window(&desktop, "Notes", false);
    assert_eq!(viewer.size(), (300, 200));
    desktop.wait(|state| state.sharing == Some(Sharing::Windows));
    let capture = viewer.picture();
    for (x, y) in [(0, 0), (299, 0), (0, 199), (299, 199), (150, 100)] {
        assert_eq!(capture.pixel(x, y), RED);
    }

    // The app also draws while the window is on no screen.
    desktop.press(&[SUPER, DIGIT_2]);
    desktop.wait(|state| state.outputs[0].workspace == 2);
    viewer.request();
    app.paint(GREEN);
    app.wait(|event| *event == Event::Frame);
    assert_eq!(viewer.result(Duration::from_secs(5)).unwrap().pixel(0, 0), GREEN);
}

#[test]
fn a_window_with_another_size_needs_another_buffer() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    app.wait(|event| *event == Event::Focus(true));
    let mut viewer = Viewer::window(&desktop, "Notes", false);
    viewer.picture();
    viewer.request();
    desktop.press(&[SUPER, LEFT]);
    app.wait(|event| matches!(event, Event::Size(width, _) if *width != 300));
    assert_eq!(viewer.refusal(), FailureReason::BufferConstraints);
    let size = viewer.size();
    assert_ne!(size, (300, 200));
    assert_eq!(viewer.picture().pixel(size.0 - 1, size.1 - 1), RED);
}

#[test]
fn a_component_can_follow_the_cursor_over_a_window() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.pointer(19, 55);
    app.show_cursor(BLUE);
    let mut viewer = Viewer::cursor(&desktop, "Notes");
    viewer.wait_for_pointer(Some((10, 20)));
    assert_eq!(viewer.size(), (64, 64));
    let capture = viewer.picture();
    assert_eq!(capture.area_of(BLUE), Some((0, 0, 16, 16)));
    assert_eq!(capture.area_of(RED), None);
    assert_eq!(viewer.hotspot(), Some((app::HOTSPOT, app::HOTSPOT)));
    // The cursor alone is no share.
    assert_eq!(desktop.wait(|_| true).sharing, None);
    desktop.pointer(600, 400);
    viewer.wait_for_pointer(None);
}

#[test]
fn a_locked_session_shares_nothing() {
    let mut desktop = Desktop::start_with(800, 600, "motion = false", "");
    let _app = App::open(&desktop, "Notes", RED, (300, 200));
    let mut screen = Viewer::screen(&desktop, true);
    let mut window = Viewer::window(&desktop, "Notes", true);
    assert!(screen.picture().area_of(RED).is_some() && window.picture().area_of(RED).is_some());
    screen.request();
    window.request();
    let _screen = lock(&mut desktop);
    let patience = Duration::from_secs(5);
    let captures = [screen.result(patience).unwrap(), window.result(patience).unwrap()];
    for capture in captures {
        let color = capture.pixel(0, 0);
        let (width, height) = capture.size;
        let is_even = (0..width).all(|x| (0..height).all(|y| capture.pixel(x, y) == color));
        assert!(is_even && color != RED && color != GREEN);
    }
    screen.nothing_changes();
    desktop.end_lock_screen("unlock\n");
    assert!(screen.result(patience).unwrap().area_of(RED).is_some());
}

#[test]
fn a_share_ends_with_its_window_or_by_the_user() {
    let mut desktop = Desktop::start(800, 600);
    let app = App::open(&desktop, "Notes", RED, (300, 200));
    let mut window = Viewer::window(&desktop, "Notes", false);
    let mut screen = Viewer::screen(&desktop, false);
    window.picture();
    drop(app);
    window.wait_for_end();
    desktop.wait(|state| state.sharing.is_some() && state.windows.is_empty());
    screen.picture();
    screen.request();
    // The request may get the picture without the window, or end with the share.
    desktop.send(&Command::StopSharing);
    screen.wait_for_end();
    desktop.wait(|state| state.sharing.is_none());
}

#[test]
fn a_share_keeps_the_screen_on() {
    let idle = "[idle]\ndim = 0\nlock = 0.01";
    let mut desktop = Desktop::start_with(800, 600, "motion = false", idle);
    let mut viewer = Viewer::screen(&desktop, false);
    thread::sleep(Duration::from_millis(1500));
    assert!(!desktop.wait(|_| true).locked);
    viewer.end();
    desktop.wait(|state| state.locked);
}

#[test]
fn the_question_about_a_share_opens_by_itself_and_takes_no_earlier_key() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    app.wait(|event| *event == Event::Focus(true));
    let mut question = App::open_part(&desktop, SHARE, BLUE, (400, 100));
    question.wait(|event| *event == Event::Focus(true));
    assert_eq!(desktop.picture().area_of(BLUE), Some((200, 35, 400, 100)));
    desktop.press(&[DOWN]);
    question.wait(|event| *event == Event::Key(DOWN, true));
    desktop.pointer(700, 500);
    desktop.click(BUTTON_LEFT);
    question.wait(|event| *event == Event::Close);
    app.wait(|event| *event == Event::Focus(true));

    // A locked session does not show it.
    desktop.press(&[SUPER, ESCAPE]);
    desktop.wait(|state| state.locked);
    let question = App::open_part(&desktop, SHARE, BLUE, (400, 100));
    assert_eq!(question.events, [Event::Close]);
}

#[test]
fn a_dialog_for_a_password_waits_for_its_answer() {
    let mut desktop = Desktop::start(800, 600);
    let mut app = App::open(&desktop, "Notes", RED, (300, 200));
    app.wait(|event| *event == Event::Focus(true));
    let bright = desktop.picture();
    let mut dialog = App::open_part(&desktop, PROMPT, BLUE, (400, 100));
    dialog.wait(|event| *event == Event::Focus(true));
    let picture = desktop.picture();
    assert_eq!(picture.area_of(BLUE), Some((200, 35, 400, 100)));
    // The rest of the screen is darker.
    for (x, y) in [(100, 100), (700, 500), (400, 10)] {
        let sum = |picture: &desktop::Picture| -> i32 {
            picture.pixel(x, y).iter().map(|part| i32::from(*part)).sum()
        };
        assert!(sum(&picture) < sum(&bright) * 3 / 4, "{x} {y}");
    }

    // No click and no key changes something else.
    desktop.pointer(100, 200);
    desktop.click(BUTTON_LEFT);
    desktop.press(&[SUPER, SPACE]);
    desktop.press(&[SUPER, M]);
    desktop.press(&[SUPER, Q]);
    desktop.press(&[SUPER, DIGIT_2]);
    desktop.press(&[DOWN]);
    dialog.wait(|event| *event == Event::Key(DOWN, true));
    let state = desktop.wait(|_| true);
    assert_eq!((state.outputs[0].workspace, &state.panel), (1, &None));
    let is_quiet = |event: &Event| !matches!(event, Event::Close | Event::Button(..));
    assert!(app.events.iter().chain(&dialog.events).all(is_quiet));
    let share = App::open_part(&desktop, SHARE, GREEN, (400, 100));
    assert_eq!(share.events, [Event::Close]);
    assert_eq!(desktop.picture().area_of(BLUE), Some((200, 35, 400, 100)));

    drop(dialog);
    app.wait(|event| *event == Event::Focus(true));
    assert_eq!(desktop.picture_with(|picture| picture.pixel(100, 100) == RED), None);
}

#[test]
fn a_dialog_for_a_password_comes_back_after_the_lock_screen() {
    let mut desktop = Desktop::start_with(800, 600, "motion = false", "");
    let mut dialog = App::open_part(&desktop, PROMPT, BLUE, (400, 100));
    dialog.wait(|event| *event == Event::Focus(true));
    let screen = lock(&mut desktop);
    dialog.wait(|event| *event == Event::Focus(false));
    assert_eq!(desktop.picture().area_of(BLUE), None);
    desktop.end_lock_screen("unlock\n");
    dialog.wait(|event| *event == Event::Focus(true));
    assert_eq!(desktop.picture().area_of(BLUE), Some((200, 35, 400, 100)));
    drop((dialog, screen));
    desktop.wait(|state| !state.locked);

    // A request during the lock also waits.
    let _screen = lock(&mut desktop);
    let mut dialog = App::open_part(&desktop, PROMPT, BLUE, (400, 100));
    assert_eq!(desktop.picture().area_of(BLUE), None);
    assert!(!dialog.events.contains(&Event::Focus(true)));
    desktop.end_lock_screen("unlock\n");
    dialog.wait(|event| *event == Event::Focus(true));
}

#[test]
fn the_background_is_sharp_behind_windows_and_blurred_behind_the_lock_screen() {
    // The left half is red, and the right one is blue.
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("halves.png");
    let color = |x, _| if x < 200 { rgba(RED) } else { rgba(BLUE) };
    image::RgbaImage::from_fn(400, 300, color).save(&path).unwrap();
    let appearance = format!("scheme = \"dark\"\nmotion = false\npicture = {path:?}");
    let mut desktop = Desktop::start_with(800, 600, &appearance, "");
    let sharp = |picture: &desktop::Picture| {
        picture.pixel(390, 300) == RED && picture.pixel(410, 300) == BLUE
    };
    assert!(desktop.picture_with(sharp).is_none());

    // The program for the lock screen opens no window here, so the background is all there is.
    desktop.press(&[SUPER, ESCAPE]);
    desktop.wait(|state| state.locked);
    let picture = desktop.picture();
    let red = |x| i16::from(picture.pixel(x, 300)[0]);
    assert!(red(50) < i16::from(RED[0]) / 2);
    assert!(red(50) > red(400) && red(400) > red(750));
    assert!((red(398) - red(402)).abs() < 12);
}

fn rgba([red, green, blue]: [u8; 3]) -> image::Rgba<u8> {
    image::Rgba([red, green, blue, 255])
}

#[test]
fn an_x11_app_opens_as_a_window() {
    let mut desktop = Desktop::start(800, 600);
    assert!(desktop.programs().iter().all(|(name, _)| name != "xwayland-satellite"));
    let old = Old::open(&desktop, "Old", RED, (300, 200));
    let state = desktop.wait(|state| state.windows.iter().any(|window| window.focused));
    assert_eq!((&*state.windows[0].title, &*state.windows[0].app_id), ("Old", "Old"));
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(RED) == Some((9, 35, 300, 200))),
        None
    );
    desktop.press(&[A]);
    assert_eq!(old.key(), A);
}

#[test]
fn an_x11_menu_sees_the_end_of_the_work_in_its_app() {
    let mut desktop = Desktop::start(800, 600);
    let old = Old::open(&desktop, "Old", RED, (300, 200));
    desktop.wait(|state| state.windows.iter().any(|window| window.focused));
    let is_outside = |(x, y): (i16, i16)| x >= 300 && y >= 200;

    // A menu belongs to the window with the focus, and the X server learns of the focus later than the compositor.
    desktop.press(&[A]);
    assert_eq!(old.key(), A);
    desktop.pointer(100, 100);
    let menu = old.open_menu((20, 30), (100, 60), BLUE);
    assert_eq!(
        desktop.picture_with(|picture| picture.area_of(BLUE) == Some((29, 65, 100, 60))),
        None
    );
    desktop.click(BUTTON_LEFT);
    assert_eq!(old.click(), (91, 65));
    desktop.pointer(700, 500);
    desktop.click(BUTTON_LEFT);
    assert!(is_outside(old.click()));
    old.close_menu(menu);

    // The focus also leaves the app by a key.
    let _native = App::open(&desktop, "Notes", GREEN, (300, 200));
    desktop.wait(|state| state.windows.len() == 2 && state.windows[1].focused);
    desktop.press(&[SUPER, K]);
    desktop.wait(|state| state.windows[0].focused);
    old.open_menu((20, 30), (100, 60), BLUE);
    desktop.picture_with(|picture| picture.area_of(BLUE).is_some());
    desktop.press(&[SUPER, J]);
    assert!(is_outside(old.click()));
}

#[test]
fn x11_apps_can_start_after_a_crash_of_their_server() {
    let mut desktop = Desktop::start(800, 600);
    let display = desktop.display();
    let _first = Old::open(&desktop, "First", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    let programs = desktop.programs();
    let (_, process) = programs.iter().find(|(name, _)| name == "xwayland-satellite").unwrap();
    let servers = desktop::children(*process);
    let process = Pid::from_raw(i32::try_from(*process).unwrap()).unwrap();
    kill_process(process, Signal::KILL).unwrap();
    desktop.wait(|state| state.windows.is_empty());
    // The X server ends a moment later. Until then, it still accepts apps, and they end together with it.
    servers.into_iter().for_each(desktop::wait_for_end);

    let _second = Old::open(&desktop, "Second", GREEN, (300, 200));
    desktop.wait(|state| state.windows.first().is_some_and(|window| window.title == "Second"));
    desktop.press(&[SUPER, SHIFT, ESCAPE]);
    assert!(desktop.ended());
    let number = display.trim_start_matches(':');
    for path in [format!("/tmp/.X11-unix/X{number}"), format!("/tmp/.X{number}-lock")] {
        let owner = fs::read_to_string(&path).unwrap_or_default();
        assert!(!Path::new(&path).exists(), "{path} still exists with {owner}");
    }
}
