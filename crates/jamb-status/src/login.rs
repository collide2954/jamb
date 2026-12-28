//! The requests to logind that end the work with the computer.

use zbus::connection::Builder;

use crate::connect;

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
        let connection = connect(Builder::system()).await?;
        // The argument false forbids a question for a password. A window for it does not exist yet.
        connection.call_method(Some(PROGRAM), PATH, Some(MANAGER), method, &false).await?;
        Ok(())
    })
}
