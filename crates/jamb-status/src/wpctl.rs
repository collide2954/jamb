//! The program of `WirePlumber` that changes volumes.

use std::io;
use std::process::Command;

/// Runs `wpctl` and returns its output.
pub fn run(arguments: &[&str]) -> io::Result<String> {
    let mut command = Command::new("timeout");
    // Without an answer of PipeWire, wpctl would wait forever. Another language would change the decimal point.
    let output = command.args(["2", "wpctl"]).args(arguments).env("LC_ALL", "C").output()?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        let message = message.lines().last().unwrap_or_default();
        let arguments = arguments.join(" ");
        let text = format!("wpctl {arguments} ended with {}: {message}", output.status);
        return Err(io::Error::other(text));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
