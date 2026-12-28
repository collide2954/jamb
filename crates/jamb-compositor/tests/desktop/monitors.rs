//! Tests with a second monitor that comes and goes.

use jamb_control::{Command, State};

use crate::app::{App, Event};
use crate::desktop::{BLUE, Desktop, GREEN, Picture, RED};
use crate::{ESCAPE, SUPER, lock};

const SECOND: &str = "HDMI-A-1";
/// The screen of a laptop.
const LAPTOP: &str = "eDP-1";
const SIZE: (i32, i32) = (640, 480);

/// Opens a window on workspace 2 of a monitor.
fn open_on(desktop: &mut Desktop, output: &str) -> App {
    desktop.send(&Command::Show { output: output.into(), workspace: 2 });
    let app = App::open(desktop, "Maps", BLUE, (200, 100));
    let shown = |picture: &Picture| picture.area_of(BLUE).is_some();
    assert_eq!(desktop.picture_of_with(Some(output), shown), None);
    app
}

#[test]
fn a_second_monitor_comes_and_goes() {
    let mut desktop = Desktop::start(800, 600);
    let mut notes = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.monitor(SECOND, Some(SIZE));
    notes.wait(|event| *event == Event::Monitors(2));
    let _maps = open_on(&mut desktop, SECOND);
    let place = desktop.picture_of(Some(SECOND)).area_of(BLUE);
    let mut numbers = vec![notes.newest_monitor()];

    for _ in 0..3 {
        // The windows of the second monitor wait on their workspace, and the apps forget the monitor.
        desktop.monitor(SECOND, None);
        notes.wait(|event| *event == Event::Monitors(1));
        let first =
            |picture: &Picture| picture.area_of(RED).is_some() && picture.area_of(BLUE).is_none();
        assert_eq!(desktop.picture_with(first), None);
        let state = desktop.wait(|state| state.windows.len() == 2);
        assert_eq!(state.outputs.len(), 1);

        desktop.monitor(SECOND, Some(SIZE));
        notes.wait(|event| *event == Event::Monitors(2));
        // xwayland-satellite crashes if a new monitor has the number of an earlier one.
        assert!(!numbers.contains(&notes.newest_monitor()));
        numbers.push(notes.newest_monitor());
        let back = |picture: &Picture| picture.area_of(BLUE) == place;
        assert_eq!(desktop.picture_of_with(Some(SECOND), back), None);
    }
}

#[test]
fn a_new_monitor_shows_nothing_of_a_locked_session() {
    let mut desktop = Desktop::start(800, 600);
    desktop.monitor(SECOND, Some(SIZE));
    let _maps = open_on(&mut desktop, SECOND);
    let _screen = lock(&mut desktop);
    desktop.monitor(SECOND, None);
    desktop.monitor(SECOND, Some(SIZE));
    for _ in 0..5 {
        assert_eq!(desktop.picture_of(Some(SECOND)).area_of(BLUE), None);
    }
    desktop.press(&[SUPER, ESCAPE]);
    assert_eq!(desktop.picture_of(Some(SECOND)).area_of(BLUE), None);
    assert_ne!(desktop.picture().area_of(GREEN), None);

    desktop.end_lock_screen("unlock\n");
    desktop.wait(|state| !state.locked);
    let shown = |picture: &Picture| picture.area_of(BLUE).is_some();
    assert_eq!(desktop.picture_of_with(Some(SECOND), shown), None);
}

#[test]
fn a_closed_lid_turns_the_laptop_off_if_there_is_another_monitor() {
    let mut desktop = Desktop::start(800, 600);
    desktop.monitor(LAPTOP, Some(SIZE));
    let mut maps = open_on(&mut desktop, LAPTOP);
    let place = desktop.picture_of(Some(LAPTOP)).area_of(BLUE);
    let names = |state: &State| -> Vec<String> {
        state.outputs.iter().map(|output| output.name.clone()).collect()
    };

    desktop.send(&Command::Lid { closed: true });
    desktop.wait(|state| names(state) == ["HEADLESS-1"]);
    maps.wait(|event| *event == Event::Monitors(1));

    // Without another monitor, the laptop is on also below the lid.
    desktop.send(&Command::Monitor { name: "HEADLESS-1".into(), size: None });
    desktop.wait(|state| names(state) == [LAPTOP]);
    let back = |picture: &Picture| picture.area_of(BLUE) == place;
    assert_eq!(desktop.picture_of_with(Some(LAPTOP), back), None);
    desktop.monitor(SECOND, Some(SIZE));
    desktop.wait(|state| names(state) == [SECOND]);

    // The window is in its place again after the lid opens.
    desktop.send(&Command::Lid { closed: false });
    desktop.wait(|state| state.outputs.len() == 2);
    assert_eq!(desktop.picture_of_with(Some(LAPTOP), back), None);

    // A laptop that loses its screen while the lid is closed does not get it back.
    desktop.send(&Command::Lid { closed: true });
    desktop.wait(|state| names(state) == [SECOND]);
    desktop.send(&Command::Monitor { name: LAPTOP.into(), size: None });
    desktop.send(&Command::Lid { closed: false });
    desktop.monitor("DP-1", Some(SIZE));
    desktop.wait(|state| names(state) == [SECOND, "DP-1"]);
}
