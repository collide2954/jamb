//! Compares the state with a real PipeWire, which runs in a folder of the test.
#![expect(clippy::unwrap_used, reason = "A test ends at the first unexpected result")]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use futures::channel::mpsc::UnboundedReceiver;
use jamb_sound::{Change, Node, Sound, watch};

const PATIENCE: Duration = Duration::from_secs(20);

/// Two outputs, a microphone and an app that plays.
const DEVICES: &str = r#"
context.objects = [
  { factory = adapter args = { factory.name = support.null-audio-sink media.class = Audio/Sink
      node.name = speakers node.description = "Speakers" audio.position = [ FL FR ] priority.session = 2000 } }
  { factory = adapter args = { factory.name = support.null-audio-sink media.class = Audio/Sink
      node.name = screen node.description = "Screen" audio.position = [ FL FR ] priority.session = 1000 } }
  { factory = adapter args = { factory.name = support.null-audio-sink media.class = Audio/Source/Virtual
      node.name = microphone node.description = "Microphone" audio.position = [ MONO ] } }
]
context.modules = [
  { name = libpipewire-module-loopback args = { audio.position = [ FL FR ]
      capture.props = { node.name = song-input }
      playback.props = { node.name = song application.name = "Music" media.name = "A song" } } }
]
"#;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// PipeWire reads the folder from the environment, so the test itself is another process.
fn command(program: impl AsRef<std::ffi::OsStr>, folder: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env("XDG_RUNTIME_DIR", folder)
        .env("XDG_CONFIG_HOME", folder.join("config"))
        .env("XDG_STATE_HOME", folder.join("state"))
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .stdin(Stdio::null());
    command
}

/// Starts a server without its messages about the missing system bus.
fn server(program: &str, folder: &Path) -> Server {
    Server(command(program, folder).stderr(Stdio::null()).spawn().unwrap())
}

#[test]
fn the_state_follows_a_real_server() {
    let folder = tempfile::tempdir().unwrap();
    let settings = folder.path().join("config/pipewire/pipewire.conf.d");
    fs::create_dir_all(&settings).unwrap();
    fs::write(settings.join("devices.conf"), DEVICES).unwrap();
    // The program under test starts first, so it also has to wait for the server.
    let mut test = command(env::current_exe().unwrap(), folder.path())
        .args(["--exact", "with_a_server", "--ignored", "--nocapture"])
        .spawn()
        .unwrap();
    let _server = server("pipewire", folder.path());
    let start = Instant::now();
    while !folder.path().join("pipewire-0").exists() {
        assert!(start.elapsed() < PATIENCE, "PipeWire did not start");
        thread::sleep(Duration::from_millis(10));
    }
    let _manager = server("wireplumber", folder.path());
    assert!(test.wait().unwrap().success());
}

#[test]
#[ignore = "The other test runs it with a server"]
fn with_a_server() {
    let mut states = watch();
    let sound = wait(&mut states, |sound| {
        sound.outputs.len() == 2
            && sound.output().is_some()
            && sound.input().is_some()
            && !sound.apps.is_empty()
    });
    let names = |nodes: &[Node]| nodes.iter().map(|node| node.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&sound.outputs), ["Speakers", "Screen"]);
    assert_eq!(names(&sound.inputs), ["Microphone"]);
    let song = &sound.apps[0];
    assert_eq!((song.name.as_str(), song.media.as_str()), ("Music", "A song"));
    let speakers = sound.output().unwrap().clone();
    assert_eq!(speakers.name, "Speakers");
    let screen = sound.outputs[1].id;

    Change::Volume(speakers.id, 35).apply().unwrap();
    wait(&mut states, |sound| sound.output().is_some_and(|node| node.percent == 35 && !node.muted));
    Change::Mute(speakers.id, true).apply().unwrap();
    wait(&mut states, |sound| sound.output().is_some_and(|node| node.percent == 35 && node.muted));
    Change::Volume(song.id, 60).apply().unwrap();
    wait(&mut states, |sound| sound.apps.iter().any(|app| app.percent == 60));
    Change::Default(screen).apply().unwrap();
    let last = wait(&mut states, |sound| sound.output().is_some_and(|node| node.id == screen));
    // A change of one property keeps the names.
    assert_eq!(names(&last.outputs), ["Speakers", "Screen"]);
    assert_eq!(names(&last.apps), ["Music"]);
    Change::Volume(9999, 50).apply().unwrap_err();
}

/// Waits for a state and returns it.
fn wait(states: &mut UnboundedReceiver<Sound>, expected: impl Fn(&Sound) -> bool) -> Sound {
    let start = Instant::now();
    let mut last = Sound::default();
    while start.elapsed() < PATIENCE {
        if let Ok(sound) = states.try_recv() {
            if expected(&sound) {
                return sound;
            }
            last = sound;
        } else {
            thread::sleep(Duration::from_millis(5));
        }
    }
    panic!("The last state is {last:#?}");
}
