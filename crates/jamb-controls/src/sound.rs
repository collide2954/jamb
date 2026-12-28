//! The rows of the panel for the sound.

use jamb_control::{Device, Level};
use jamb_sound::{Node, Sound};

use crate::row::{Row, Shape, Target};

/// Returns the rows. Without a state, `PipeWire` has not answered yet.
pub fn rows(sound: Option<&Sound>) -> Vec<Row> {
    let Some(sound) = sound else {
        return vec![Shape::Nothing("Waiting for the sound").alone()];
    };
    let mut rows = vec![Shape::Heading("Output").alone()];
    add_devices(&mut rows, Device::Sound, &sound.outputs, "No output");
    rows.extend([Shape::Line.alone(), Shape::Heading("Microphone").alone()]);
    add_devices(&mut rows, Device::Microphone, &sound.inputs, "No microphone");
    if !sound.apps.is_empty() {
        rows.extend([Shape::Line.alone(), Shape::Heading("Apps").alone()]);
        rows.extend(sound.apps.iter().map(|app| {
            let name = Some(name(app, &sound.apps).to_owned());
            Shape::Level { name, level: level(Device::Sound, app) }.with(Target::Volume(app.id))
        }));
    }
    rows
}

fn add_devices(rows: &mut Vec<Row>, of: Device, nodes: &[Node], nothing: &'static str) {
    if nodes.is_empty() {
        rows.push(Shape::Nothing(nothing).alone());
    }
    let present = nodes.iter().find(|node| node.is_default);
    rows.extend(present.map(|node| {
        Shape::Level { name: None, level: level(of, node) }.with(Target::Volume(node.id))
    }));
    rows.extend(nodes.iter().map(|node| {
        let choice = Shape::Choice { name: node.name.clone(), detail: "", chosen: node.is_default };
        choice.with(Target::Device(node.id))
    }));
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
        let targets: Vec<Target> =
            rows(Some(&sound)).into_iter().filter_map(|row| row.target).collect();
        assert_eq!(targets, [Target::Volume(2), Target::Device(1), Target::Device(2)]);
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
