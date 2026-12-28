//! Tests with a second monitor that comes and goes.

use jamb_control::Command;

use crate::app::{App, Event};
use crate::desktop::{BLUE, Desktop, GREEN, Picture, RED};
use crate::{ESCAPE, SUPER, lock};

const SECOND: &str = "HDMI-A-1";
const SIZE: (i32, i32) = (640, 480);

/// Opens a window on the second monitor.
fn open_second(desktop: &mut Desktop) -> App {
    desktop.send(&Command::Show { output: SECOND.into(), workspace: 2 });
    let app = App::open(desktop, "Maps", BLUE, (200, 100));
    let shown = |picture: &Picture| picture.area_of(BLUE).is_some();
    assert_eq!(desktop.picture_of_with(Some(SECOND), shown), None);
    app
}

#[test]
fn a_second_monitor_comes_and_goes() {
    let mut desktop = Desktop::start(800, 600);
    let mut notes = App::open(&desktop, "Notes", RED, (300, 200));
    desktop.wait(|state| state.windows.len() == 1);
    desktop.monitor(SECOND, Some(SIZE));
    notes.wait(|event| *event == Event::Monitors(2));
    let _maps = open_second(&mut desktop);
    let place = desktop.picture_of(Some(SECOND)).area_of(BLUE);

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
        let back = |picture: &Picture| picture.area_of(BLUE) == place;
        assert_eq!(desktop.picture_of_with(Some(SECOND), back), None);
    }
}

#[test]
fn a_new_monitor_shows_nothing_of_a_locked_session() {
    let mut desktop = Desktop::start(800, 600);
    desktop.monitor(SECOND, Some(SIZE));
    let _maps = open_second(&mut desktop);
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
