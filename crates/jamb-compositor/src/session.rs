//! The programs of the session and their environment.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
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

/// Returns the name for an app that only has a program.
pub fn app_of(program: &[String]) -> &str {
    program.first().and_then(|path| path.rsplit('/').next()).unwrap_or_default()
}

/// Starts an app. In a session, it gets a systemd unit of its own with its name.
pub fn spawn(jamb: &Jamb, app: &str, program: &[String]) {
    static NUMBER: AtomicU32 = AtomicU32::new(1);
    let Some((name, arguments)) = program.split_first() else {
        return;
    };
    let mut command = if jamb.backend.is_session() {
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let mut command = Command::new("systemd-run");
        command.args(["--user", "--quiet", "--collect", "--slice=app.slice"]);
        command.arg(format!("--unit={}", unit(app, process::id(), number)));
        command.arg("--").arg(name);
        command
    } else {
        Command::new(name)
    };
    // The outer desktop of a window can have a display too.
    command.args(arguments).env_remove("DISPLAY").envs(jamb.environment.iter().cloned());
    run(command);
}

/// Returns the name of a unit as the convention of the desktops defines it, from which the portal reads the app. A hyphen
/// divides its parts, so the hyphens of the app are escaped.
fn unit(app: &str, process: u32, number: u32) -> String {
    let mut name = String::from("app-jamb-");
    for byte in app.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_') {
            name.push(char::from(byte));
        } else {
            let _ = write!(name, "\\x{byte:02x}");
        }
    }
    format!("{name}@{process}n{number}.service")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unit_has_the_name_of_its_app() {
        assert_eq!(unit("org.gnome.Nautilus", 7, 1), "app-jamb-org.gnome.Nautilus@7n1.service");
        assert_eq!(unit("claude-desktop", 7, 2), "app-jamb-claude\\x2ddesktop@7n2.service");
    }

    #[test]
    fn a_program_gives_its_app_a_name() {
        assert_eq!(app_of(&["/usr/bin/foot".into(), "-e".into()]), "foot");
        assert_eq!(app_of(&[]), "");
    }
}
