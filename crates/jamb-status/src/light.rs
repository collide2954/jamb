//! The light of the internal screen.

use std::path::Path;
use std::{env, fs};

use zbus::OwnedObjectPath;
use zbus::connection::Builder;

use crate::connect;

/// The folder in which Linux describes the light of the screens.
const FOLDER: &str = "/sys/class/backlight";

const LOGIN: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";

/// The light of a screen, in the units of its driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Light {
    pub name: String,
    pub now: u32,
    pub max: u32,
}

/// Returns the present light, or nothing on a computer without a screen of its own.
pub fn read() -> Option<Light> {
    find(Path::new(FOLDER))
}

/// Returns the light of the internal screen. Of two drivers for one light, the firmware knows it best.
fn find(folder: &Path) -> Option<Light> {
    let lights = fs::read_dir(folder).ok()?.flatten().filter_map(|light| {
        let text = |name: &str| fs::read_to_string(light.path().join(name)).ok();
        let number = |name: &str| text(name)?.trim().parse::<u32>().ok();
        let order = match text("type")?.trim() {
            "firmware" => 0,
            "platform" => 1,
            _ => 2,
        };
        let name = light.file_name().into_string().ok()?;
        let (now, max) = (number("brightness")?, number("max_brightness")?);
        (max > 0).then_some((order, Light { name, now, max }))
    });
    let least = lights.min_by(|(one, a), (other, b)| (one, &a.name).cmp(&(other, &b.name)));
    least.map(|(_, light)| light)
}

impl Light {
    /// Returns the brightness as the eye sees it. The eye notices a small change much better in a dark picture, so the
    /// level is the square root of the light.
    pub fn percent(&self) -> u8 {
        #[expect(clippy::cast_precision_loss, reason = "The error is far below one percent")]
        let part = self.now as f32 / self.max as f32;
        percent(part.sqrt())
    }

    /// Returns the light for a level. It is never 0, which turns some screens off.
    pub fn at(&self, percent: u8) -> u32 {
        let square = u64::from(percent) * u64::from(percent);
        let light = (u64::from(self.max) * square + 5_000) / 10_000;
        u32::try_from(light).unwrap_or(self.max).clamp(1, self.max)
    }

    /// Changes the light. logind accepts this only from the visible session.
    pub fn set(&mut self, now: u32) -> zbus::Result<()> {
        zbus::block_on(write(&self.name, now))?;
        self.now = now;
        Ok(())
    }
}

async fn write(name: &str, value: u32) -> zbus::Result<()> {
    let connection = connect(Builder::system()).await?;
    let id = env::var("XDG_SESSION_ID").unwrap_or_else(|_| "auto".to_owned());
    let reply = connection.call_method(Some(LOGIN), PATH, Some(MANAGER), "GetSession", &id).await?;
    let session: OwnedObjectPath = reply.body().deserialize()?;
    let body = ("backlight", name, value);
    let path = session.as_str();
    connection.call_method(Some(LOGIN), path, Some(SESSION), "SetBrightness", &body).await?;
    Ok(())
}

/// Returns a part of the whole in percent.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "The result is between 0 and 255"
)]
pub fn percent(part: f32) -> u8 {
    (part * 100.0).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_firmware_is_before_the_other_drivers() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(find(folder.path()), None);
        assert_eq!(find(Path::new("/nonexistent")), None);
        let add = |name: &str, kind: &str, max: &str| {
            let path = folder.path().join(name);
            fs::create_dir(&path).unwrap();
            for (file, text) in [("type", kind), ("brightness", "7"), ("max_brightness", max)] {
                fs::write(path.join(file), format!("{text}\n")).unwrap();
            }
        };
        let found = || find(folder.path()).map(|light| light.name);
        add("a_broken", "firmware", "0");
        assert_eq!(found(), None);
        add("intel_backlight", "raw", "1515");
        assert_eq!(found().as_deref(), Some("intel_backlight"));
        add("other", "raw", "100");
        assert_eq!(found().as_deref(), Some("intel_backlight"));
        add("vendor", "firmware", "15");
        assert_eq!(found().as_deref(), Some("vendor"));
    }
}
