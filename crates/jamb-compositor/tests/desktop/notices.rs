//! A session bus with only the service for notifications.
#![expect(clippy::unused_self, reason = "The macro only takes methods")]
#![expect(clippy::used_underscore_binding, reason = "The macro uses each argument")]

use std::collections::HashMap;
use std::os::unix::net::UnixListener;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use tempfile::TempDir;
use zbus::connection::Builder;
use zbus::{Guid, OwnedVariant, block_on, interface};

use crate::desktop::PATIENCE;

struct Bus;

#[interface(name = "org.freedesktop.DBus")]
impl Bus {
    fn hello(&self) -> &'static str {
        ":1.1"
    }
}

struct Notifications(Sender<(String, String)>);

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[expect(clippy::too_many_arguments, reason = "The specification defines them")]
    fn notify(
        &self,
        _app: String,
        _replaces: u32,
        _icon: String,
        title: String,
        text: String,
        _actions: Vec<String>,
        _hints: HashMap<String, OwnedVariant>,
        _time: i32,
    ) -> u32 {
        self.0.send((title, text)).unwrap();
        1
    }
}

/// The titles and the texts of the notifications.
pub struct Notices {
    folder: TempDir,
    received: Receiver<(String, String)>,
}

impl Notices {
    /// Returns the address of the bus.
    pub fn address(&self) -> String {
        format!("unix:path={}", self.folder.path().join("bus").display())
    }

    pub fn next(&self) -> (String, String) {
        self.received.recv_timeout(PATIENCE).unwrap()
    }

    pub fn is_empty(&self) -> bool {
        self.received.try_recv().is_err()
    }
}

pub fn listen() -> Notices {
    let folder = tempfile::tempdir().unwrap();
    let (sender, received) = channel();
    let listener = UnixListener::bind(folder.path().join("bus")).unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let service = Notifications(sender.clone());
            let bus = Builder::unix_stream(stream.unwrap())
                .server(Guid::generate())
                .p2p()
                .serve_at("/org/freedesktop/DBus", Bus)
                .serve_at("/org/freedesktop/Notifications", service)
                .build();
            let bus = block_on(bus).unwrap();
            // The connection must live until the program has its answer.
            thread::spawn(move || block_on(bus.closed()));
        }
    });
    Notices { folder, received }
}
