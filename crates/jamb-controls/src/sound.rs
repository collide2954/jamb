//! The rows of the panel for the sound.

use jamb_control::{Device, Level};
use jamb_sound::{Node, Sound};

use crate::row::{Row, Shape, Target};

/// Returns the rows for the output, the microphone and the apps. Their icons tell the groups.
pub fn rows(sound: &Sound) -> Vec<Row> {
    let apps = sound.apps.iter().map(|app| {
        let name = Some(name(app, &sound.apps).to_owned());
        Shape::Level { name, level: level(Device::Sound, app) }.with(Target::Volume(app.id))
    });
    Row::groups([
        devices(Device::Sound, &sound.outputs, "No output"),
        devices(Device::Microphone, &sound.inputs, "No microphone"),
        apps.collect(),
    ])
}

/// Returns the volume of the present device, and all devices if the user has a choice.
fn devices(of: Device, nodes: &[Node], nothing: &'static str) -> Vec<Row> {
    let present = nodes.iter().find(|node| node.is_default);
    let volume = present.map(|node| {
        Shape::Level { name: None, level: level(of, node) }.with(Target::Volume(node.id))
    });
    let choices = nodes.iter().filter(|_| nodes.len() > 1).map(|node| {
        let choice = Shape::Choice { name: node.name.clone(), detail: "", chosen: node.is_default };
        choice.with(Target::Device(node.id))
    });
    let nothing = nodes.is_empty().then(|| Shape::Nothing(nothing).alone());
    nothing.into_iter().chain(volume).chain(choices).collect()
}

const fn level(of: Device, node: &Node) -> Level {
    Level { of, percent: node.percent, muted: node.muted }
}

/// Returns the name of an app. If it plays more than one thing, each of them has its own title.
fn name<'a>(app: &'a Node, apps: &[Node]) -> &'a str {
    let is_alone = !apps.iter().any(|other| other.id != app.id && other.name == app.name);
    if is_alone || app.media.trim().is_empty() { &app.name } else { &app.media }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: u32, name: &str, media: &str, is_default: bool) -> Node {
        let (name, media) = (name.into(), media.into());
        Node { id, name, media, percent: 45, muted: false, is_default }
    }

    #[test]
    fn the_present_device_has_the_volume_above_all_devices() {
        let sound = Sound {
            outputs: vec![node(1, "Speakers", "", false), node(2, "Headset", "", true)],
            ..Sound::default()
        };
        let targets: Vec<Target> = rows(&sound).into_iter().filter_map(|row| row.target).collect();
        assert_eq!(targets, [Target::Volume(2), Target::Device(1), Target::Device(2)]);
    }

    #[test]
    fn a_device_without_another_one_shows_only_its_volume() {
        let sound = Sound { outputs: vec![node(1, "Speakers", "", true)], ..Sound::default() };
        let expected = [
            Shape::Level { name: None, level: level(Device::Sound, &sound.outputs[0]) }
                .with(Target::Volume(1)),
            Shape::Line.alone(),
            Shape::Nothing("No microphone").alone(),
        ];
        assert_eq!(format!("{:?}", rows(&sound)), format!("{expected:?}"));
    }

    #[test]
    fn two_sounds_of_an_app_have_their_titles() {
        let apps = [
            node(1, "Firefox", "A talk", false),
            node(2, "Firefox", "", false),
            node(3, "Music", "A song", false),
        ];
        let names: Vec<&str> = apps.iter().map(|app| name(app, &apps)).collect();
        assert_eq!(names, ["A talk", "Firefox", "Music"]);
    }
}
