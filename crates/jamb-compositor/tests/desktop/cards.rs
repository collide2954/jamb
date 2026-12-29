//! The cards of the installed program for notifications.

use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

use zbus::{Connection, Variant, block_on};

use crate::desktop::{BLUE, Desktop, PATIENCE, Picture};
use crate::rgba;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// Shows a notification and returns its number, or nothing before the service exists.
pub fn show(bus: &Connection, title: &str) -> Option<u32> {
    let hints = HashMap::<&str, Variant<'_>>::new();
    let body = ("Test", 0_u32, "", title, "Text", Vec::<&str>::new(), hints, -1);
    let answer = block_on(bus.call_method(Some(NAME), PATH, Some(NAME), "Notify", &body)).ok()?;
    Some(answer.body().deserialize().unwrap())
}

/// Shows the first notification, as soon as the service exists.
pub fn show_first(bus: &Connection) -> u32 {
    let start = Instant::now();
    loop {
        if let Some(id) = show(bus, "First") {
            return id;
        }
        assert!(start.elapsed() < PATIENCE, "The service for notifications did not start");
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn close(bus: &Connection, id: u32) {
    let body = (id,);
    block_on(bus.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &body)).unwrap();
}

#[test]
#[ignore = "It needs the installed packages, so packaging/installed.sh runs it"]
fn a_card_goes_away_if_its_notification_ends_while_it_opens() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("picture.png");
    image::RgbaImage::from_pixel(800, 600, rgba(BLUE)).save(&path).unwrap();
    let mut desktop = Desktop::start_installed(800, 600, &format!("picture = {path:?}"));
    // The first card is below the right end of the bar.
    let card = |picture: &Picture| picture.pixel(700, 60) != BLUE;

    let bus = block_on(Connection::session()).unwrap();
    let first = show_first(&bus);
    assert_eq!(desktop.picture_with(card), None);
    close(&bus, first);
    assert_eq!(desktop.picture_with(|picture| !card(picture)), None);

    // The screen has room for three cards, so each later one ends the oldest at once.
    let ids: Vec<u32> = (0..60).map(|_| show(&bus, "Short").unwrap()).collect();
    for id in ids {
        close(&bus, id);
    }
    // A card that still opens would come after the end of its notification.
    thread::sleep(Duration::from_secs(1));
    assert_eq!(desktop.picture_with(|picture| !card(picture)), None);
}
