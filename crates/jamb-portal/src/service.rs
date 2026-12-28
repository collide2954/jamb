//! The service `org.freedesktop.impl.portal.ScreenCast` for `xdg-desktop-portal`, which speaks with the apps.

#![expect(
    clippy::needless_pass_by_value,
    clippy::unused_self,
    clippy::used_underscore_binding,
    reason = "The interface and the macro decide the form of the methods"
)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use iced::futures::channel::mpsc::UnboundedSender;
use iced::futures::channel::oneshot;
use zbus::connection::Builder;
use zbus::{Connection, ObjectServer, OwnedObjectPath, OwnedVariant, Variant, interface};

use crate::source::{Kinds, Source, remember};

const NAME: &str = "org.freedesktop.impl.portal.desktop.jamb";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SESSION: &str = "org.freedesktop.impl.portal.Session";

/// The bits of the kinds of sources.
const SCREENS: u32 = 1;
const WINDOWS: u32 = 2;

/// The mode in which a permission lasts longer than the app.
const LASTING: u32 = 2;

type Results = HashMap<&'static str, OwnedVariant>;

/// The way in which an app receives the cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum Cursor {
    #[default]
    Hidden = 1,
    /// The cursor is a part of the picture.
    Embedded = 2,
    /// The place and the image of the cursor come beside the picture.
    Beside = 4,
}

/// The wish of an app for its share.
#[derive(Debug)]
pub struct Wish {
    pub kinds: Kinds,
    pub cursor: Cursor,
    /// The duration of the permission. It is 0 for one share, 1 until the app ends, and 2 for longer.
    persist: u32,
    /// The data of an earlier permission.
    pub earlier: Option<OwnedVariant>,
}

impl Wish {
    /// The app wants a permission that lasts longer than itself.
    pub const fn can_last(&self) -> bool {
        self.persist == LASTING
    }
}

impl Default for Wish {
    fn default() -> Self {
        let kinds = Kinds { screens: true, windows: false };
        Self { kinds, cursor: Cursor::default(), persist: 0, earlier: None }
    }
}

/// A request that waits for its answer.
#[derive(Debug)]
pub struct Question {
    /// The path of the session, which is its name.
    pub session: String,
    pub app_id: String,
    pub wish: Wish,
    pub answer: oneshot::Sender<Answer>,
}

#[derive(Debug)]
pub enum Answer {
    Shared {
        source: Source,
        stream: Stream,
        /// The app can have the source again without a question.
        lasts: bool,
    },
    Refused,
    Failed,
}

/// A stream of PipeWire with the pictures of a source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stream {
    pub node: u32,
    /// The number of the node that PipeWire never uses again.
    pub serial: Option<u64>,
    /// The place and the size of a screen in logical pixels.
    pub area: Option<((i32, i32), (i32, i32))>,
}

#[derive(Debug)]
pub enum Call {
    Ask(Question),
    /// The app does not wait for the answer any more, or ends the session.
    End {
        session: String,
    },
}

type Wishes = Arc<Mutex<HashMap<String, Wish>>>;

fn lock(wishes: &Wishes) -> MutexGuard<'_, HashMap<String, Wish>> {
    wishes.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
struct ScreenCast {
    calls: UnboundedSender<Call>,
    /// The sessions without a stream.
    wishes: Wishes,
}

#[interface(name = "org.freedesktop.impl.portal.ScreenCast")]
impl ScreenCast {
    async fn create_session(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: String,
        _options: HashMap<String, Variant<'_>>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let name = session_handle.to_string();
        lock(&self.wishes).insert(name.clone(), Wish::default());
        let session = Session { name, calls: self.calls.clone(), wishes: Arc::clone(&self.wishes) };
        match server.at(&session_handle, session).await {
            Ok(None) => (0, HashMap::from([("session_id", text(session_handle.as_str()))])),
            Ok(Some(_)) | Err(_) => (2, Results::new()),
        }
    }

    fn select_sources(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: String,
        options: HashMap<String, Variant<'_>>,
    ) -> (u32, Results) {
        let mut wishes = lock(&self.wishes);
        let Some(wish) = wishes.get_mut(session_handle.as_str()) else {
            return (2, Results::new());
        };
        let number = |name: &str| match options.get(name) {
            Some(Variant::U32(number)) => Some(*number),
            _ => None,
        };
        let kinds = number("types").unwrap_or(SCREENS);
        let earlier = options.get("restore_data").and_then(|data| data.try_to_owned().ok());
        *wish = Wish {
            kinds: Kinds { screens: kinds & SCREENS != 0, windows: kinds & WINDOWS != 0 },
            cursor: match number("cursor_mode") {
                Some(2) => Cursor::Embedded,
                Some(4) => Cursor::Beside,
                _ => Cursor::Hidden,
            },
            persist: number("persist_mode").unwrap_or(0),
            earlier,
        };
        (0, Results::new())
    }

    async fn start(
        &self,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        _options: HashMap<String, Variant<'_>>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let session = session_handle.to_string();
        let Some(wish) = lock(&self.wishes).remove(&session) else {
            return (2, Results::new());
        };
        let persist = wish.persist;
        let request = Request { session: session.clone(), calls: self.calls.clone() };
        // Without this object, the app only cannot take its request back.
        let _ = server.at(&handle, request).await;
        let (answer, answered) = oneshot::channel();
        // Without a receiver, the program is about to end.
        let _ = self.calls.unbounded_send(Call::Ask(Question { session, app_id, wish, answer }));
        let answer = answered.await.unwrap_or(Answer::Failed);
        let _ = server.remove::<Request, _>(&handle).await;
        match answer {
            Answer::Shared { source, stream, lasts } => {
                (0, results(&source, &stream, persist, lasts))
            }
            Answer::Refused => (1, Results::new()),
            Answer::Failed => (2, Results::new()),
        }
    }

    #[zbus(property)]
    fn available_source_types(&self) -> u32 {
        SCREENS | WINDOWS
    }

    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        Cursor::Hidden as u32 | Cursor::Embedded as u32 | Cursor::Beside as u32
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        6
    }
}

fn text(value: &str) -> OwnedVariant {
    Variant::from(value).try_into().unwrap_or_else(|_| OwnedVariant::from(0_u8))
}

fn results(source: &Source, stream: &Stream, persist: u32, lasts: bool) -> Results {
    let kind = if matches!(source, Source::Screen(_)) { SCREENS } else { WINDOWS };
    let mut properties = HashMap::from([("source_type", Variant::from(kind))]);
    if let Some(serial) = stream.serial {
        properties.insert("pipewire-serial", serial.into());
    }
    if let Some((position, size)) = stream.area {
        properties.insert("position", Variant::from(position));
        properties.insert("size", Variant::from(size));
    }
    let persist = if persist == LASTING && !lasts { 0 } else { persist };
    let mut results = vec![
        ("streams", Variant::from(vec![(stream.node, properties)])),
        ("persist_mode", persist.into()),
    ];
    if persist != 0 {
        results.push(("restore_data", Variant::from(remember(source))));
    }
    let owned = |(name, value): (_, Variant<'_>)| Some((name, value.try_into().ok()?));
    results.into_iter().filter_map(owned).collect()
}

/// The object with which an app takes its request back.
#[derive(Debug)]
struct Request {
    session: String,
    calls: UnboundedSender<Call>,
}

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    fn close(&self) {
        let _ = self.calls.unbounded_send(Call::End { session: self.session.clone() });
    }
}

#[derive(Debug)]
struct Session {
    name: String,
    calls: UnboundedSender<Call>,
    wishes: Wishes,
}

#[interface(name = "org.freedesktop.impl.portal.Session")]
impl Session {
    async fn close(&self, #[zbus(object_server)] server: &ObjectServer) {
        lock(&self.wishes).remove(&self.name);
        let _ = self.calls.unbounded_send(Call::End { session: self.name.clone() });
        let _ = server.remove::<Self, _>(self.name.as_str()).await;
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
}

fn service(calls: UnboundedSender<Call>) -> ScreenCast {
    ScreenCast { calls, wishes: Wishes::default() }
}

/// Offers the service on the session bus.
pub async fn serve(calls: UnboundedSender<Call>) -> zbus::Result<Connection> {
    Builder::session().name(NAME).serve_at(PATH, service(calls)).build().await
}

/// Reports to the app that a session has ended here.
pub async fn close(connection: Connection, session: String) -> zbus::Result<()> {
    connection.emit_signal(None::<&str>, &*session, SESSION, "Closed", &()).await?;
    connection.object_server().remove::<Session, _>(&*session).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
    use iced::futures::{StreamExt, future};
    use zbus::{Guid, MessageStream, ObjectPath, block_on};

    use super::*;

    const SCREEN_CAST: &str = "org.freedesktop.impl.portal.ScreenCast";
    const REQUEST: &str = "org.freedesktop.impl.portal.Request";
    const HANDLE: &str = "/request/1";
    const NAME: &str = "/session/1";

    type Reply = (u32, HashMap<String, OwnedVariant>);
    type Streams = Vec<(u32, HashMap<String, OwnedVariant>)>;

    struct Frontend {
        service: Connection,
        app: Connection,
        calls: UnboundedReceiver<Call>,
    }

    impl Frontend {
        /// Connects directly to the service, without a bus.
        async fn new() -> Self {
            let (one, other) = UnixStream::pair().unwrap();
            let (sender, calls) = unbounded();
            let builder = Builder::unix_stream(one).server(Guid::generate()).p2p();
            let service = builder.serve_at(PATH, service(sender)).build();
            let app = Builder::unix_stream(other).p2p().build();
            let (service, app) = future::try_join(service, app).await.unwrap();
            Self { service, app, calls }
        }

        async fn create(&self) -> Reply {
            let body = (path(HANDLE), path(NAME), "org.example.Call", no_options());
            let interface = Some(SCREEN_CAST);
            let call = self.app.call_method(None::<&str>, PATH, interface, "CreateSession", &body);
            call.await.unwrap().body().deserialize().unwrap()
        }

        async fn select(&self, options: &[(&str, Variant<'_>)]) -> u32 {
            let options: HashMap<&str, &Variant<'_>> =
                options.iter().map(|(name, value)| (*name, value)).collect();
            let body = (path(HANDLE), path(NAME), "org.example.Call", options);
            let interface = Some(SCREEN_CAST);
            let call = self.app.call_method(None::<&str>, PATH, interface, "SelectSources", &body);
            call.await.unwrap().body().deserialize::<Reply>().unwrap().0
        }

        /// Sends the request, and answers it as soon as it has arrived.
        async fn start(&mut self, answer: impl FnOnce(&Question) -> Answer) -> Reply {
            let body = (path(HANDLE), path(NAME), "org.example.Call", "", no_options());
            let call = self.app.call_method(None::<&str>, PATH, Some(SCREEN_CAST), "Start", &body);
            let answered = async {
                let Some(Call::Ask(question)) = self.calls.next().await else { panic!() };
                assert_eq!(question.session, NAME);
                assert_eq!(question.app_id, "org.example.Call");
                let answer = answer(&question);
                question.answer.send(answer).unwrap();
            };
            let (reply, ()) = future::join(call, answered).await;
            reply.unwrap().body().deserialize().unwrap()
        }

        async fn close(&self, path: &str, interface: &str) -> bool {
            self.app.call_method(None::<&str>, path, Some(interface), "Close", &()).await.is_ok()
        }
    }

    fn path(path: &str) -> ObjectPath<'_> {
        path.try_into().unwrap()
    }

    fn no_options() -> HashMap<&'static str, Variant<'static>> {
        HashMap::new()
    }

    fn screen(lasts: bool) -> Answer {
        let area = Some(((0, 0), (1280, 720)));
        let stream = Stream { node: 42, serial: Some(99), area };
        Answer::Shared { source: Source::Screen("eDP-1".into()), stream, lasts }
    }

    #[test]
    fn an_app_gets_the_stream_of_a_screen() {
        block_on(async {
            let mut frontend = Frontend::new().await;
            let (response, results) = frontend.create().await;
            assert_eq!((response, results.contains_key("session_id")), (0, true));
            let options =
                [("types", 3_u32.into()), ("cursor_mode", 4_u32.into()), ("multiple", true.into())];
            assert_eq!(frontend.select(&options).await, 0);
            let (response, results) = frontend
                .start(|question| {
                    let wish = &question.wish;
                    assert_eq!(wish.kinds, Kinds { screens: true, windows: true });
                    assert_eq!(wish.cursor, Cursor::Beside);
                    assert!(!wish.can_last() && wish.earlier.is_none());
                    screen(false)
                })
                .await;
            assert_eq!(response, 0);
            let streams = results["streams"].try_clone().unwrap();
            let streams = Streams::try_from(streams).unwrap();
            let [(node, properties)] = &streams[..] else { panic!() };
            assert_eq!(*node, 42);
            assert_eq!(*properties["source_type"], Variant::U32(1));
            assert_eq!(*properties["pipewire-serial"], Variant::U64(99));
            assert_eq!(*properties["size"], Variant::from((1280, 720)));
            assert!(!results.contains_key("restore_data"));
        });
    }

    #[test]
    fn an_app_wants_a_screen_unless_it_says_more() {
        block_on(async {
            let mut frontend = Frontend::new().await;
            assert_eq!(frontend.select(&[]).await, 2);
            frontend.create().await;
            let (response, results) = frontend
                .start(|question| {
                    let kinds = Kinds { screens: true, windows: false };
                    assert_eq!(question.wish.kinds, kinds);
                    assert_eq!(question.wish.cursor, Cursor::Hidden);
                    Answer::Refused
                })
                .await;
            assert_eq!((response, results.len()), (1, 0));
        });
    }

    #[test]
    fn a_permission_lasts_only_if_the_user_wants_it() {
        block_on(async {
            // The app wants this duration, the user agrees, and the app gets that one.
            for (wanted, lasts, expected) in
                [(0_u32, false, 0), (1, false, 1), (2, false, 0), (2, true, 2)]
            {
                let mut frontend = Frontend::new().await;
                frontend.create().await;
                frontend.select(&[("persist_mode", wanted.into())]).await;
                let (_, results) = frontend.start(|_| screen(lasts)).await;
                assert_eq!(*results["persist_mode"], Variant::U32(expected));
                assert_eq!(results.contains_key("restore_data"), expected > 0);
                let Some(data) = results.get("restore_data") else { continue };

                // With these data, the next request has the same screen.
                let mut frontend = Frontend::new().await;
                frontend.create().await;
                frontend.select(&[("restore_data", data.try_clone().unwrap().into())]).await;
                let reply = frontend.start(|question| {
                    let present = [Source::Screen("eDP-1".into())];
                    let earlier = question.wish.earlier.as_ref().unwrap();
                    let same = crate::source::recall(earlier, &present);
                    assert_eq!(same.as_ref(), Some(&present[0]));
                    Answer::Failed
                });
                assert_eq!(reply.await.0, 2);
            }
        });
    }

    #[test]
    fn an_app_can_take_its_request_back() {
        block_on(async {
            let mut frontend = Frontend::new().await;
            frontend.create().await;
            let body = (path(HANDLE), path(NAME), "", "", no_options());
            let app = frontend.app.clone();
            let start = app.call_method(None::<&str>, PATH, Some(SCREEN_CAST), "Start", &body);
            let closed = async {
                let Some(Call::Ask(question)) = frontend.calls.next().await else { panic!() };
                assert!(frontend.close(HANDLE, REQUEST).await);
                let Some(Call::End { session }) = frontend.calls.next().await else { panic!() };
                assert_eq!(session, question.session);
            };
            let (reply, ()) = future::join(start, closed).await;
            assert_eq!(reply.unwrap().body().deserialize::<Reply>().unwrap().0, 2);
            assert!(!frontend.close(HANDLE, REQUEST).await);
        });
    }

    #[test]
    fn a_session_ends_from_both_sides() {
        block_on(async {
            let mut frontend = Frontend::new().await;
            frontend.create().await;
            assert!(frontend.close(NAME, SESSION).await);
            assert!(matches!(frontend.calls.next().await, Some(Call::End { .. })));
            assert_eq!(frontend.select(&[]).await, 2);
            assert!(!frontend.close(NAME, SESSION).await);

            frontend.create().await;
            let mut messages = MessageStream::from(&frontend.app);
            close(frontend.service.clone(), NAME.into()).await.unwrap();
            let signal = messages.next().await.unwrap().unwrap();
            assert_eq!(signal.header().member().unwrap().as_str(), "Closed");
            assert_eq!(signal.header().path().unwrap().as_str(), NAME);
            assert!(!frontend.close(NAME, SESSION).await);
        });
    }
}
