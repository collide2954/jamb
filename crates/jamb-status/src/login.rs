//! The requests to logind that end the work with the computer.
//!
//! While another user is logged in, logind wants the password of an administrator, so a request can need a long time.

use zbus::connection::Builder;

const PROGRAM: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

pub fn suspend() -> zbus::Result<()> {
    call("Suspend")
}

pub fn restart() -> zbus::Result<()> {
    call("Reboot")
}

pub fn power_off() -> zbus::Result<()> {
    call("PowerOff")
}

fn call(method: &str) -> zbus::Result<()> {
    zbus::block_on(async {
        let connection = Builder::system().build().await?;
        // The argument allows a question for a password.
        connection.call_method(Some(PROGRAM), PATH, Some(MANAGER), method, &true).await?;
        Ok(())
    })
}
