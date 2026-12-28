//! The programs of the session and their environment.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, process, thread};

use jamb_control::Panel;

use crate::backend::Kind;
use crate::settings::List;
use crate::state::{Jamb, Sockets};
use crate::x11::X11;

/// The variable with the Wayland socket for the components of Jamb.
const COMPONENTS: &str = "JAMB_COMPONENTS_DISPLAY";

/// The folder of the installed components.
const COMPONENT_FOLDER: &str = "/usr/libexec";

/// The folders in which PAM looks for a service.
const PAM_FOLDERS: [&str; 2] = ["/etc/pam.d", "/usr/lib/pam.d"];

pub fn environment(
    sockets: &Sockets,
    control: &Path,
    x11: Option<&X11>,
) -> Vec<(&'static str, String)> {
    let mut environment = vec![
        ("WAYLAND_DISPLAY", sockets.apps.clone()),
        (COMPONENTS, sockets.components.clone()),
        (jamb_control::SOCKET, control.to_string_lossy().into_owned()),
        ("XDG_CURRENT_DESKTOP", "jamb".to_owned()),
        ("XDG_SESSION_TYPE", "wayland".to_owned()),
    ];
    if let Some(x11) = x11 {
        environment.push(("DISPLAY", x11.name()));
        // Without this, the window of a Java app stays empty.
        environment.push(("_JAVA_AWT_WM_NONREPARENTING", "1".to_owned()));
    }
    environment
}

/// Starts the components that always run. systemd does this in a session, and starts them again after a crash.
pub fn start(jamb: &Jamb, kind: &Kind) {
    if *kind == Kind::Session {
        let mut update = Command::new("dbus-update-activation-environment");
        // PATH comes from the login shell of the user.
        update.arg("--systemd").args(pairs(jamb)).arg("PATH");
        let mut target = Command::new("systemctl");
        target.args(["--user", "start", "jamb.target"]);
        thread::spawn(move || {
            for mut command in [update, target] {
                report(&command.status(), &command);
            }
        });
        return;
    }
    let components = [("jamb-bar", "JAMB_BAR"), ("jamb-notifications", "JAMB_NOTIFICATIONS")];
    for (name, variable) in components {
        if let Some(command) = component(jamb, name, variable) {
            run(command);
        }
    }
}

/// Starts the launcher with a list. The result is false if the launcher is not installed.
pub fn launch(jamb: &Jamb, list: List) -> bool {
    let Some(mut launcher) = component(jamb, "jamb-launcher", "JAMB_LAUNCHER") else {
        tracing::warn!("The launcher is not installed");
        return false;
    };
    match list {
        List::All => {}
        List::Windows => _ = launcher.arg("windows"),
        List::Keys => _ = launcher.arg("keys"),
    }
    run(launcher);
    true
}

/// Starts the program for a panel. The result is false if it is not installed.
pub fn open(jamb: &Jamb, panel: Panel) -> bool {
    let Some(mut controls) = component(jamb, "jamb-controls", "JAMB_CONTROLS") else {
        tracing::warn!("The panels are not installed");
        return false;
    };
    controls.arg(panel.name());
    run(controls);
    true
}

/// Returns the command for the lock screen, or nothing if it is not installed.
pub fn lock_screen(jamb: &Jamb) -> Option<Command> {
    // Without this file, PAM refuses each password.
    let service = |folder: &str| Path::new(folder).join("jamb-lock").exists();
    if jamb.backend.is_session() && !PAM_FOLDERS.iter().copied().any(service) {
        tracing::error!("The PAM service of the lock screen is not installed");
        return None;
    }
    component(jamb, "jamb-lock", "JAMB_LOCK")
}

/// Returns the command for a component of Jamb. The tests replace its program with a variable.
fn component(jamb: &Jamb, name: &str, variable: &str) -> Option<Command> {
    let installed = || Path::new(COMPONENT_FOLDER).join(name);
    // A build from source has all programs in one folder.
    let beside = || Some(env::current_exe().ok()?.with_file_name(name));
    let found = if let Some(replaced) = env::var_os(variable) {
        PathBuf::from(replaced)
    } else if jamb.backend.is_session() {
        installed()
    } else {
        beside().filter(|path| path.exists()).unwrap_or_else(installed)
    };
    if !found.exists() {
        return None;
    }
    let mut command = Command::new(found);
    command.envs(jamb.environment.iter().cloned()).env_remove("DISPLAY");
    if let Some((_, path)) = jamb.environment.iter().find(|(name, _)| *name == COMPONENTS) {
        command.env("WAYLAND_DISPLAY", path);
    }
    Some(command)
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

pub fn report(result: &std::io::Result<process::ExitStatus>, command: &Command) {
    match result {
        Ok(status) if status.success() => {}
        Ok(status) => tracing::warn!("{} ended with {status}", name(command)),
        Err(error) => tracing::warn!("Could not start {}: {error}", name(command)),
    }
}
