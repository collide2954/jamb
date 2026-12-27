//! The programs of the session and their environment.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{env, process, thread};

use crate::backend::Kind;
use crate::state::{Jamb, Sockets};

/// The variable with the Wayland socket for the components of Jamb.
const COMPONENTS: &str = "JAMB_COMPONENTS_DISPLAY";

pub fn environment(sockets: &Sockets, control: &Path) -> Vec<(&'static str, String)> {
    vec![
        ("WAYLAND_DISPLAY", sockets.apps.clone()),
        (COMPONENTS, sockets.components.clone()),
        (jamb_control::SOCKET, control.to_string_lossy().into_owned()),
        ("XDG_CURRENT_DESKTOP", "jamb".to_owned()),
        ("XDG_SESSION_TYPE", "wayland".to_owned()),
    ]
}

/// Starts the bar. systemd does this in a session, and starts it again after a crash.
pub fn start(jamb: &Jamb, kind: &Kind) {
    if *kind == Kind::Session {
        let mut update = Command::new("dbus-update-activation-environment");
        update.arg("--systemd").args(pairs(jamb));
        let mut target = Command::new("systemctl");
        target.args(["--user", "start", "jamb.target"]);
        thread::spawn(move || {
            for mut command in [update, target] {
                report(&command.status(), &command);
            }
        });
        return;
    }
    // The tests replace the bar, or run without one.
    let beside = || Some(env::current_exe().ok()?.with_file_name("jamb-bar"));
    let bar = env::var_os("JAMB_BAR").map(PathBuf::from).or_else(beside);
    if let Some(bar) = bar.filter(|bar| bar.exists()) {
        let mut command = Command::new(bar);
        command.envs(jamb.environment.iter().cloned());
        let display = jamb.environment.iter().find(|(name, _)| *name == COMPONENTS);
        if let Some((_, path)) = display {
            command.env("WAYLAND_DISPLAY", path);
        }
        run(command);
    }
}

/// Stops the components at the end of a session.
pub fn stop(jamb: &Jamb) {
    if jamb.backend.is_session() {
        let mut command = Command::new("systemctl");
        command.args(["--user", "stop", "jamb.target"]);
        report(&command.status(), &command);
    }
}

/// Starts an app. In a session, it gets a systemd unit of its own.
pub fn spawn(jamb: &Jamb, program: &[String]) {
    static NUMBER: AtomicU32 = AtomicU32::new(1);
    let Some((name, arguments)) = program.split_first() else {
        return;
    };
    let mut command = if jamb.backend.is_session() {
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let app = Path::new(name).file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut command = Command::new("systemd-run");
        command.args(["--user", "--quiet", "--collect", "--slice=app.slice"]);
        command.arg(format!("--unit=app-jamb-{app}-{}-{number}", process::id()));
        command.arg("--").arg(name);
        command
    } else {
        Command::new(name)
    };
    command.args(arguments).envs(jamb.environment.iter().cloned()).env_remove("DISPLAY");
    run(command);
}

fn pairs(jamb: &Jamb) -> impl Iterator<Item = String> {
    jamb.environment.iter().map(|(name, value)| format!("{name}={value}"))
}

/// Runs a program without waiting for its end.
fn run(mut command: Command) {
    command.stdin(Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            thread::spawn(move || report(&child.wait(), &command));
        }
        Err(error) => tracing::warn!("Could not start {}: {error}", name(&command)),
    }
}

fn name(command: &Command) -> String {
    command.get_program().to_string_lossy().into_owned()
}

fn report(result: &std::io::Result<process::ExitStatus>, command: &Command) {
    match result {
        Ok(status) if status.success() => {}
        Ok(status) => tracing::warn!("{} ended with {status}", name(command)),
        Err(error) => tracing::warn!("Could not start {}: {error}", name(command)),
    }
}
