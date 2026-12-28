//! The control socket for the components of Jamb.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use jamb_control::{Command, OpenPanel, State, decode, encode};
use smithay::backend::input::{ButtonState, KeyState};
use smithay::input::keyboard::Keycode;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};

use crate::apps;
use crate::overlay::Kind;
use crate::settings::Action;
use crate::state::Jamb;

/// The longest line that a component can send.
const LONGEST: usize = 64 * 1024;

#[derive(Debug)]
pub struct Control {
    path: PathBuf,
    components: Vec<UnixStream>,
    state: State,
}

impl Control {
    pub fn listen(events: &LoopHandle<'static, Jamb>, path: &Path) -> Result<Self> {
        let listener = UnixListener::bind(path)
            .with_context(|| format!("Could not create {}", path.display()))?;
        listener.set_nonblocking(true)?;
        let source = Generic::new(listener, Interest::READ, Mode::Level);
        let inserted = events.insert_source(source, |_, listener, jamb| {
            while let Ok((stream, _)) = listener.accept() {
                if let Err(error) = jamb.accept_component(stream) {
                    tracing::warn!("Could not accept a component: {error:#}");
                }
            }
            Ok(PostAction::Continue)
        });
        inserted.map_err(|error| error.error)?;
        Ok(Self { path: path.to_owned(), components: Vec::new(), state: State::default() })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sends the state to every component if it has changed.
    pub fn report(&mut self, state: State) {
        if self.state == state {
            return;
        }
        self.state = state;
        if let Ok(line) = encode(&self.state) {
            // A component that does not read its states loses the connection.
            self.components.retain_mut(|component| component.write_all(&line).is_ok());
        }
    }
}

impl Jamb {
    fn accept_component(&mut self, mut stream: UnixStream) -> Result<()> {
        stream.set_nonblocking(true)?;
        stream.write_all(&encode(&self.control.state)?)?;
        self.control.components.push(stream.try_clone()?);
        let mut received = Vec::new();
        let source = Generic::new(stream, Interest::READ, Mode::Level);
        let inserted = self.events.insert_source(source, move |_, stream, jamb| {
            let mut buffer = [0; 4096];
            loop {
                match (&**stream).read(&mut buffer) {
                    Ok(0) => return Ok(PostAction::Remove),
                    Ok(length) => {
                        received.extend_from_slice(buffer.get(..length).unwrap_or_default());
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(_) => return Ok(PostAction::Remove),
                }
            }
            while let Some(end) = received.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = received.drain(..=end).collect();
                match decode(&String::from_utf8_lossy(&line)) {
                    Ok(command) => jamb.obey(command),
                    Err(error) => tracing::warn!("A component sent an unknown command: {error}"),
                }
            }
            if received.len() > LONGEST {
                tracing::warn!("A component sent a line without an end");
                return Ok(PostAction::Remove);
            }
            Ok(PostAction::Continue)
        });
        inserted.map_err(|error| error.error)?;
        Ok(())
    }

    fn obey(&mut self, command: Command) {
        let simulated = matches!(
            command,
            Command::Key { .. }
                | Command::Pointer { .. }
                | Command::Button { .. }
                | Command::Monitor { .. }
                | Command::Lid { .. }
                | Command::Picture { .. }
        );
        if simulated && !self.backend.is_headless() {
            tracing::warn!("Only the headless compositor accepts simulated input");
            return;
        }
        if simulated && !matches!(command, Command::Picture { .. }) {
            self.active();
        }
        let acts = matches!(
            command,
            Command::Show { .. }
                | Command::Focus { .. }
                | Command::Hide { .. }
                | Command::Run { .. }
                | Command::Start { .. }
        );
        let is_from_panel = matches!(
            command,
            Command::Panel { .. } | Command::Scheme { .. } | Command::Awake { .. }
        );
        if self.is_locked() && (acts || is_from_panel) {
            tracing::warn!("The session is locked, so a command had no effect");
            return;
        }
        if acts {
            self.close_panel();
        }
        let time = self.milliseconds();
        match command {
            Command::Show { output, workspace } => {
                self.desk.activate_output(&output);
                self.desk.show(workspace);
                self.arrange();
            }
            Command::Focus { id } => {
                self.desk.focus(id);
                self.arrange();
            }
            Command::Hide { id } => {
                self.desk.hide(id);
                self.arrange();
            }
            Command::Run { action } => {
                if let Some(action) = Action::parse(&action) {
                    self.run(action);
                } else {
                    tracing::warn!("A component sent the unknown action `{action}`");
                }
            }
            Command::Start { app, name, program } => apps::spawn(self, &app, &name, &program),
            Command::Panel { panel, output } => {
                self.desk.activate_output(&output);
                self.toggle_overlay(Kind::Panel(OpenPanel { panel, output }));
            }
            Command::Unread { apps } => {
                self.unread = apps;
                self.report();
            }
            Command::StopSharing => self.stop_sharing(),
            Command::Scheme { scheme } => self.set_scheme(scheme),
            Command::Awake { awake } => self.set_awake(awake),
            Command::Key { code, pressed } => {
                let state = if pressed { KeyState::Pressed } else { KeyState::Released };
                self.key(Keycode::new(code + 8), state, time);
            }
            Command::Pointer { x, y } => self.move_pointer((x, y).into()),
            Command::Button { code, pressed } => {
                let state = if pressed { ButtonState::Pressed } else { ButtonState::Released };
                self.button(code, state, time);
            }
            Command::Monitor { name, size } => self.change_monitor(&name, size),
            Command::Lid { closed } => self.set_lid(closed),
            Command::Picture { path, output } => {
                self.backend.request_picture(path, output.as_deref());
                self.queue_draw();
            }
        }
    }
}
