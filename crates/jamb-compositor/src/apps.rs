//! The start of the apps, and the report about an app that does not open.

use std::fmt::Write as _;
use std::io::{self, Read, Write as _};
use std::os::unix::process::ExitStatusExt as _;
use std::process::{self, Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use jamb_status::notice;

use crate::state::Jamb;

/// An app that ends with an error in this time and without a window did not open.
const START: Duration = Duration::from_secs(10);

/// The time between two looks at an app that starts.
const STEP: Duration = Duration::from_millis(100);

/// The highest number of looks at the journal. The error of an app arrives there a moment after its end.
const LOOKS: u32 = 5;

/// The part of the output that Jamb keeps, in bytes.
const OUTPUT: usize = 4096;

/// The highest number of letters of an error in a notification.
const LONGEST: usize = 200;

const NO_MESSAGE: &str = "The app gave no reason.";

/// Returns the name for an app that only has a program.
pub fn app_of(program: &[String]) -> &str {
    program.first().and_then(|path| path.rsplit('/').next()).unwrap_or_default()
}

/// Starts an app. In a session, it gets a systemd unit of its own with its ID. A notification with its name reports an error
/// at the start.
pub fn spawn(jamb: &Jamb, app: &str, name: &str, program: &[String]) {
    static NUMBER: AtomicU32 = AtomicU32::new(1);
    let Some((path, arguments)) = program.split_first() else {
        return;
    };
    let unit = jamb.backend.is_session().then(|| {
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        unit(app, process::id(), number)
    });
    let mut command = if let Some(unit) = &unit {
        let mut command = Command::new("systemd-run");
        // With `--wait`, this program ends together with the app and has the same result.
        command.args(["--user", "--quiet", "--collect", "--wait", "--slice=app.slice"]);
        // Some apps start with a short shell script, whose variables are not for systemd.
        command.args(["--expand-environment=no", &format!("--unit={unit}")]);
        command.arg("--").arg(path);
        command
    } else {
        Command::new(path)
    };
    // The outer desktop of a window can have a display too.
    command.args(arguments).env_remove("DISPLAY").envs(jamb.environment.iter().cloned());
    command.stdin(Stdio::null()).stderr(Stdio::piped());
    let name = name.to_owned();
    let (next, first) = (Arc::clone(&jamb.next_id), jamb.next_id.load(Ordering::Relaxed));
    thread::spawn(move || {
        let Some(error) = follow(command, unit.as_deref()) else {
            return;
        };
        // The app did open. A terminal, for example, ends with the result of its last command.
        if next.load(Ordering::Relaxed) != first {
            tracing::warn!("{name} ended with an error: {error}");
            return;
        }
        tracing::warn!("Could not open {name}: {error}");
        if let Err(error) = notice::send(&format!("Could not open {name}"), &error) {
            tracing::warn!("Could not show a notification: {error}");
        }
    });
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

/// Runs an app, and returns its error if it does not open.
fn follow(mut command: Command, unit: Option<&str>) -> Option<String> {
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Some(message(&error)),
    };
    let output = Arc::new(Mutex::new(Vec::new()));
    if let Some(errors) = child.stderr.take() {
        let output = Arc::clone(&output);
        thread::spawn(move || copy(errors, &output));
    }
    let status = match first_end(&mut child) {
        Ok(Some(status)) => status,
        Ok(None) => {
            if unit.is_some() {
                // This is only `systemd-run`. The app runs in its unit, and the journal has its errors.
                let _ = child.kill();
            }
            let _ = child.wait();
            return None;
        }
        Err(error) => return Some(message(&error)),
    };
    if is_fine(status) {
        return None;
    }
    // The last output can arrive after the end.
    thread::sleep(STEP);
    let text = output.lock().unwrap_or_else(PoisonError::into_inner);
    let text = String::from_utf8_lossy(&text).into_owned();
    let error = last_line(&text).or_else(|| journal(unit?));
    Some(error.unwrap_or_else(|| NO_MESSAGE.into()))
}

/// Returns the text of an error without its number.
fn message(error: &io::Error) -> String {
    let text = error.to_string();
    text.split(" (os error").next().unwrap_or_default().to_owned()
}

/// Returns true for an app that ended by itself or by a request.
fn is_fine(status: ExitStatus) -> bool {
    /// The signals `SIGHUP`, `SIGINT` and `SIGTERM`.
    const REQUESTS: [i32; 3] = [1, 2, 15];
    status.success() || status.signal().is_some_and(|signal| REQUESTS.contains(&signal))
}

/// Returns the result of an app that ends during its start.
fn first_end(child: &mut Child) -> io::Result<Option<ExitStatus>> {
    let end = Instant::now() + START;
    while Instant::now() < end {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        thread::sleep(STEP);
    }
    Ok(None)
}

/// Copies the errors of an app to those of Jamb, and keeps the last ones.
fn copy(mut errors: impl Read, output: &Mutex<Vec<u8>>) {
    let mut part = [0; OUTPUT];
    while let Ok(length @ 1..) = errors.read(&mut part) {
        let new = part.get(..length).unwrap_or_default();
        let _ = io::stderr().write_all(new);
        let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
        output.extend_from_slice(new);
        let old = output.len().saturating_sub(OUTPUT);
        output.drain(..old);
    }
}

/// Reads the last error of a unit from the journal, without the lines of systemd.
fn journal(unit: &str) -> Option<String> {
    let mut command = Command::new("journalctl");
    command.args(["--user", "--quiet", "--output=cat", "--lines=20"]);
    command.arg(format!("_SYSTEMD_USER_UNIT={unit}"));
    (0..LOOKS).find_map(|_| {
        thread::sleep(STEP);
        last_line(&String::from_utf8_lossy(&command.output().ok()?.stdout))
    })
}

/// Returns the last line that is not empty, which is the error itself in most programs.
fn last_line(output: &str) -> Option<String> {
    let line = output.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    let line = line.chars().filter(|letter| !letter.is_control());
    Some(line.take(LONGEST).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(script: &str) -> Option<String> {
        let mut command = Command::new("sh");
        command.args(["-c", script]).stderr(Stdio::piped());
        follow(command, None)
    }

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

    #[test]
    fn an_error_at_the_start_has_its_last_line() {
        let terminal =
            "echo starting >&2; echo 'emacs: standard input is not a tty' >&2; echo >&2; exit 1";
        assert_eq!(run(terminal).unwrap(), "emacs: standard input is not a tty");
        assert_eq!(run("exit 3").unwrap(), NO_MESSAGE);
        assert_eq!(run("kill -SEGV $$").unwrap(), NO_MESSAGE);
        let missing = follow(Command::new("/usr/bin/a-program-that-does-not-exist"), None);
        assert_eq!(missing.unwrap(), "No such file or directory");
    }

    #[test]
    fn an_app_that_ends_by_itself_has_no_error() {
        assert_eq!(run("echo 'a warning' >&2"), None);
        assert_eq!(run("kill $$"), None);
    }

    #[test]
    fn a_long_output_keeps_only_its_end() {
        let output = Mutex::new(Vec::new());
        let text = "ä".repeat(3 * OUTPUT) + "\nthe end";
        copy(text.as_bytes(), &output);
        let kept = output.into_inner().unwrap();
        assert_eq!(kept.len(), OUTPUT);
        assert_eq!(last_line(&String::from_utf8_lossy(&kept)).unwrap(), "the end");
        assert_eq!(last_line(&"ä".repeat(500)).unwrap().chars().count(), LONGEST);
        assert_eq!(last_line("\u{1b}[31mred\n \n").unwrap(), "[31mred");
    }
}
