//! The windows of the session, which a start after a crash opens again. Only their apps and places are in the file, and not
//! their titles.

use std::path::PathBuf;
use std::time::Duration;
use std::{env, fs, io};

use jamb_apps::Languages;
use jamb_desk::{Desk, Window, WindowId};
use serde::{Deserialize, Serialize};

use crate::apps;
use crate::state::Jamb;

/// The time between a change and its record. A drag changes a window with each movement.
const DELAY: Duration = Duration::from_secs(1);

/// The time before the apps start again. The old ones end when they lose the compositor, and some run only once.
const PAUSE: Duration = Duration::from_secs(1);

/// The time in which a new window gets the place of an earlier one.
const LIMIT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Session {
    /// The name of the active output.
    active: String,
    outputs: Vec<Shown>,
    /// In the order of opening.
    windows: Vec<Kept>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Shown {
    output: String,
    workspace: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Kept {
    app_id: String,
    /// The place in the order of the last use. The focused window has the number 0.
    turn: usize,
    window: Window,
}

#[derive(Debug, Default)]
pub struct Restore {
    /// Only a real session has a file, because nothing starts a window of another desktop again.
    path: Option<PathBuf>,
    /// The last content of the file.
    written: Session,
    is_waiting: bool,
    /// The windows of the last session that are not open again.
    missing: Vec<Kept>,
    /// The windows that are open again, by the order of their last use.
    opened: Vec<(usize, WindowId)>,
}

impl Restore {
    pub fn new(is_window: bool) -> Self {
        let folder = env::var_os("XDG_RUNTIME_DIR").filter(|_| !is_window);
        let path = folder.map(|folder| PathBuf::from(folder).join("jamb-session.toml"));
        Self { path, ..Self::default() }
    }

    /// Reads the last session, and tells the desk which workspace each output had.
    pub fn read(&mut self, desk: &mut Desk) {
        let Some(path) = &self.path else {
            return;
        };
        let session: io::Result<Session> = fs::read_to_string(path)
            .and_then(|text| toml::from_str(&text).map_err(io::Error::other));
        match session {
            Ok(session) => {
                for shown in &session.outputs {
                    desk.remember(&shown.output, shown.workspace);
                }
                self.missing.clone_from(&session.windows);
                self.written = session;
            }
            Err(error) => tracing::warn!("Could not read the last session: {error}"),
        }
    }

    /// Removes the file after the user has logged out.
    pub fn forget(&self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }

    fn write(&mut self, session: Session) {
        let Some(path) = self.path.as_ref().filter(|_| session != self.written) else {
            return;
        };
        // A crash during the write leaves the old file.
        let new = path.with_extension("new");
        let written = toml::to_string(&session)
            .map_err(io::Error::other)
            .and_then(|text| fs::write(&new, text))
            .and_then(|()| fs::rename(&new, path));
        match written {
            Ok(()) => self.written = session,
            Err(error) => tracing::warn!("Could not record the session: {error}"),
        }
    }
}

impl Jamb {
    /// Records the windows in a moment.
    pub fn keep_session(&mut self) {
        if self.restore.path.is_none() || self.restore.is_waiting {
            return;
        }
        self.restore.is_waiting = true;
        self.later(DELAY, |jamb| {
            jamb.restore.is_waiting = false;
            let session = jamb.session();
            jamb.restore.write(session);
        });
    }

    fn session(&self) -> Session {
        let recent = self.desk.recent();
        let open = self.desk.windows().iter().filter_map(|window| {
            Some(Kept {
                app_id: self.app_id_of(window.id)?,
                turn: recent.iter().position(|id| *id == window.id)?,
                window: window.clone(),
            })
        });
        // A second crash must not lose the windows that are still missing after the first one.
        let missing = self.restore.missing.iter().cloned();
        let missing = missing.map(|kept| Kept { turn: kept.turn + recent.len(), ..kept });
        let shown = |output: &jamb_desk::Output| Shown {
            output: output.name.clone(),
            workspace: output.workspace,
        };
        Session {
            active: self.desk.active_output().map_or_default(|output| output.name.clone()),
            outputs: self.desk.outputs().iter().map(shown).collect(),
            windows: open.chain(missing).collect(),
        }
    }

    /// Opens the apps of the last session again, each one once.
    pub fn restore_session(&mut self) {
        self.desk.activate_output(&self.restore.written.active.clone());
        self.later(PAUSE, |jamb| {
            let apps = jamb_apps::load(&Languages::of_user());
            let mut started = Vec::new();
            for kept in &jamb.restore.missing {
                let Some(app) = jamb_apps::find(&kept.app_id, &apps) else {
                    tracing::warn!(
                        "Could not find the app of a window with the ID {}",
                        kept.app_id
                    );
                    continue;
                };
                if !started.contains(&&app.id) {
                    started.push(&app.id);
                    apps::spawn(jamb, &app.id, &app.name, &app.program);
                }
            }
        });
        self.later(PAUSE + LIMIT, |jamb| {
            jamb.restore.missing.clear();
            jamb.restore.opened.clear();
            jamb.keep_session();
        });
    }

    /// Moves a new window to the place of the first missing window of its app.
    pub fn restore_window(&mut self, id: WindowId, app_id: &str) {
        let missing = &mut self.restore.missing;
        let Some(index) = missing.iter().position(|kept| kept.app_id == app_id) else {
            return;
        };
        let Kept { turn, mut window, .. } = missing.remove(index);
        window.id = id;
        self.desk.restore(window);
        self.restore.opened.push((turn, id));
        self.restore.opened.sort_unstable();
        let opened: Vec<WindowId> = self.restore.opened.iter().map(|(_, id)| *id).collect();
        self.desk.lower(&opened);
    }
}

#[cfg(test)]
mod tests {
    use jamb_desk::{Place, Rect};

    use super::*;

    #[test]
    fn a_session_comes_back_from_its_file() {
        let mut desk = Desk::new(26);
        desk.connect("eDP-1", Rect::new(0, 0, 1920, 1080));
        for id in 1..=2 {
            desk.open(id, (400, 300));
        }
        desk.set_place(1, Some(Place::Maximized));
        desk.place_towards(jamb_desk::Direction::Left);
        desk.send(1, 4);
        let kept = |window: &Window| {
            let mut window = window.clone();
            // The ID is not in the file.
            window.id = 0;
            Kept { app_id: "org.example.Notes".into(), turn: 0, window }
        };
        let windows = desk.windows().iter().map(kept).collect();
        let outputs = vec![Shown { output: "eDP-1".into(), workspace: 1 }];
        let session = Session { active: "eDP-1".into(), outputs, windows };
        let text = toml::to_string(&session).unwrap();
        assert_eq!(toml::from_str::<Session>(&text).unwrap(), session);
    }
}
