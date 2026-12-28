//! The change between the light and the dark scheme.

use std::process::Command;
use std::{fs, io, thread};

use anyhow::{Context, Result};
use jamb_control::Scheme;

use crate::session::report;
use crate::settings::{self, Appearance};
use crate::state::Jamb;

impl Jamb {
    pub fn change_scheme(&mut self) {
        self.set_scheme(match self.settings.scheme {
            Scheme::Light => Scheme::Dark,
            Scheme::Dark => Scheme::Light,
        });
    }

    /// Changes the scheme of the desktop and of the apps, and writes it into the settings.
    pub fn set_scheme(&mut self, scheme: Scheme) {
        if self.settings.scheme == scheme {
            return;
        }
        self.settings.scheme = scheme;
        self.report();
        self.queue_draw();
        if let Err(error) = save(scheme) {
            tracing::warn!("The next session has the old scheme: {error:#}");
        }
        // In a window, the apps belong to the outer desktop.
        if !self.backend.is_window() {
            thread::spawn(move || change_apps(scheme));
        }
    }
}

/// Changes the setting of the apps, which they read through `xdg-desktop-portal-gtk`.
fn change_apps(scheme: Scheme) {
    let value = match scheme {
        Scheme::Light => "default",
        Scheme::Dark => "prefer-dark",
    };
    let mut command = Command::new("gsettings");
    command.args(["set", "org.gnome.desktop.interface", "color-scheme", value]);
    report(&command.status(), &command);
}

/// Writes the scheme into the settings, and keeps the rest of the file.
fn save(scheme: Scheme) -> Result<()> {
    let path = settings::folder().join("appearance.toml");
    let text = match fs::read_to_string(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        text => text.with_context(|| format!("Could not read {}", path.display()))?,
    };
    let text = replace(&text, scheme)
        .with_context(|| format!("Could not change the text of {}", path.display()))?;
    fs::create_dir_all(settings::folder())?;
    // The file can be a link into another folder, for example one with all settings of the user.
    let target = fs::canonicalize(&path).unwrap_or(path);
    let new = target.with_extension("toml.new");
    fs::write(&new, text)?;
    fs::rename(new, target)?;
    Ok(())
}

/// Returns the text of `appearance.toml` with another scheme, or nothing if the text has a mistake.
fn replace(text: &str, scheme: Scheme) -> Option<String> {
    let name = match scheme {
        Scheme::Light => "light",
        Scheme::Dark => "dark",
    };
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    let present = lines.iter_mut().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let comment = value.split_once('#').map(|(_, comment)| comment.trim_end().to_owned());
        (key.trim() == "scheme").then_some((line, comment))
    });
    match present {
        Some((line, Some(comment))) => *line = format!("scheme = \"{name}\" #{comment}\n"),
        Some((line, None)) => *line = format!("scheme = \"{name}\"\n"),
        None => lines.insert(0, format!("scheme = \"{name}\"\n")),
    }
    let changed = lines.concat();
    let read = |text: &str| toml::from_str::<Appearance>(text).ok();
    let expected = Appearance { scheme, ..read(text)? };
    (read(&changed)? == expected).then_some(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rest_of_the_file_stays() {
        let dark = |text| replace(text, Scheme::Dark);
        for (text, expected) in [
            ("", "scheme = \"dark\"\n"),
            ("motion = false", "scheme = \"dark\"\nmotion = false"),
            ("scheme = \"light\"", "scheme = \"dark\"\n"),
            (
                "# Mine\nmotion = true\n  scheme='light' # by day\npicture = \"a = b\"\n",
                "# Mine\nmotion = true\nscheme = \"dark\" # by day\npicture = \"a = b\"\n",
            ),
        ] {
            assert_eq!(dark(text).as_deref(), Some(expected), "{text}");
        }
        assert_eq!(replace("scheme = \"dark\"\n", Scheme::Light).unwrap(), "scheme = \"light\"\n");
    }

    #[test]
    fn a_file_with_a_mistake_does_not_change() {
        for text in
            ["scheme = ", "colour = 3", "\"scheme\" = \"light\"", "motion = \"\"\"\nscheme = 1"]
        {
            assert_eq!(replace(text, Scheme::Dark), None, "{text}");
        }
    }
}
