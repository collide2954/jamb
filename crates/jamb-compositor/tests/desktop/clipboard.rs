//! The clipboard of the installed components.

use std::fs::{self, File};

use zbus::{Connection, block_on};

use crate::cards::{close, show_first};
use crate::desktop::{BLUE, Desktop, Picture};
use crate::rgba;

/// The compositor can offer a text to a clipboard that is just closing. libwayland then ends the connection of the program
/// with the next offer. This needs less than a millisecond between both, so the test looks for the end of a clipboard.
#[test]
#[ignore = "It needs the installed packages, so packaging/installed.sh runs it"]
fn a_component_keeps_its_clipboard_without_a_window() {
    let folder = tempfile::tempdir().unwrap();
    let (path, log) = (folder.path().join("picture.png"), folder.path().join("log"));
    image::RgbaImage::from_pixel(800, 600, rgba(BLUE)).save(&path).unwrap();
    // With this variable, libwayland writes each message of a program.
    let mut desktop = Desktop::start_installed_with_log(
        (800, 600),
        &format!("picture = {path:?}"),
        File::create(&log).unwrap(),
        &[("WAYLAND_DEBUG", "client")],
    );
    let card = |picture: &Picture| picture.pixel(700, 60) != BLUE;

    let bus = block_on(Connection::session()).unwrap();
    for _ in 0..3 {
        let id = show_first(&bus);
        assert_eq!(desktop.picture_with(card), None);
        close(&bus, id);
        assert_eq!(desktop.picture_with(|picture| !card(picture)), None);
    }

    let text = String::from_utf8_lossy(&fs::read(&log).unwrap()).into_owned();
    assert!(text.contains("get_data_device("), "No component has a clipboard");
    let is_end = |line: &&str| line.contains("wl_data_device#") && line.contains(".release(");
    assert_eq!(text.lines().find(is_end), None);
}
