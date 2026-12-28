//! The stream of PipeWire with the pictures of a source. Each stream has a thread of its own.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs::File;
use std::io::Cursor as Bytes;
use std::os::fd::{AsFd, AsRawFd};
use std::ptr::NonNull;
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use pipewire::channel::{self, Receiver, Sender};
use pipewire::context::ContextRc;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::properties;
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{ChoiceValue, Object, Pod, Property, Value, object, property};
use pipewire::spa::support::system::IoFlags;
use pipewire::spa::sys;
use pipewire::spa::utils::{
    Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Rectangle, SpaTypes,
};
use pipewire::stream::{Stream as PipeWireStream, StreamFlags, StreamRc, StreamState};
use rustix::time::{ClockId, clock_gettime};
use wayland_client::protocol::wl_buffer::WlBuffer;

use crate::buffer::{Content, DAMAGE, HEADER, LARGEST, Raw, SMALLEST};
use crate::capture::{self, Capture, PIXEL, Part, Size};
use crate::service::{Cursor, Stream};
use crate::source::Source;

/// The highest number of pictures in a second.
const RATE: u32 = 30;

/// PipeWire drops a picture if the app is not ready for it, without a report. So a new stream repeats its picture for this
/// time with this distance.
const SETTLING: Duration = Duration::from_secs(1);
const REPEAT: Duration = Duration::from_millis(100);

/// The usual, the lowest and the highest number of buffers.
const BUFFERS: (i32, i32, i32) = (4, 2, 8);

#[derive(Debug)]
pub enum Report {
    Started(Stream),
    /// The stream has ended, or has not started for this reason.
    Ended(Option<String>),
}

/// A share that runs until this value is dropped, or until its source ends.
pub struct Cast(Sender<()>);

impl std::fmt::Debug for Cast {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cast").finish_non_exhaustive()
    }
}

impl Drop for Cast {
    fn drop(&mut self) {
        // The thread can have ended already.
        let _ = self.0.send(());
    }
}

/// Starts to share a source.
pub fn start(source: Source, cursor: Cursor, report: impl Fn(Report) + Send + 'static) -> Cast {
    let (sender, orders) = channel::channel();
    thread::spawn(move || {
        let result = run(&source, cursor, orders, |stream| report(Report::Started(stream)));
        report(Report::Ended(result.err().map(|error| format!("{error:#}"))));
    });
    Cast(sender)
}

/// An event of PipeWire. The callbacks only collect them, because they can run inside each other.
#[derive(Debug)]
enum Event {
    State(StreamState),
    Format(Size),
    Added(Raw, File),
    Removed(Raw),
    Failed(String),
}

type Events = Rc<RefCell<VecDeque<Event>>>;

/// The part of the state that the callbacks need.
#[derive(Debug)]
struct Shared {
    events: Events,
    cursor: Cursor,
    size: Size,
}

impl Shared {
    fn push(&self, event: Event) {
        self.events.borrow_mut().push_back(event);
    }
}

#[derive(Debug)]
struct Buffer {
    raw: Raw,
    /// PipeWire and the compositor use the same memory.
    _file: File,
    shared: WlBuffer,
    /// The part in which the buffer differs from the last picture.
    outdated: Option<Part>,
}

/// The last picture of the capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Nothing,
    /// The app did not listen yet, or expected another size.
    Earlier,
    ToApp,
}

/// Turns the events of the compositor into buffers for PipeWire.
struct Caster {
    capture: Capture,
    stream: StreamRc,
    cursor: Cursor,
    buffers: Vec<Buffer>,
    /// The buffer for the next picture.
    held: Option<Raw>,
    is_streaming: bool,
    /// The size of the pictures that the app expects.
    format: Option<Size>,
    /// The time of the next buffer.
    next: Instant,
    shown: Shown,
    cursor_changed: bool,
    /// The time after which the app receives each picture.
    settled: Instant,
    number: u64,
}

fn run(
    source: &Source,
    cursor: Cursor,
    orders: Receiver<()>,
    started: impl Fn(Stream),
) -> Result<()> {
    let capture = Capture::open(source, cursor)?;
    pipewire::init();
    let main = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main, None)?;
    let core = context.connect_rc(None).context("Could not connect to PipeWire")?;
    let events = Events::default();
    let failed = Rc::clone(&events);
    let _core_events = core
        .add_listener_local()
        .error(move |_, _, _, message| {
            failed.borrow_mut().push_back(Event::Failed(message.to_owned()));
        })
        .register();
    let properties = properties! {
        "media.class" => "Video/Source",
        "media.role" => "Screen",
        "node.name" => "jamb-portal",
        "node.description" => "Screen sharing of Jamb",
    };
    let stream = StreamRc::new(core, "jamb-portal", properties)?;
    let shared = Shared { events: Rc::clone(&events), cursor, size: capture.size() };
    let _stream_events = listen(&stream, shared)?;
    let formats = [format(capture.size())?];
    stream.connect(
        Direction::Output,
        None,
        StreamFlags::DRIVER | StreamFlags::ALLOC_BUFFERS,
        &mut pods(&formats)?,
    )?;

    let area = capture.area;
    let has_ended = Rc::new(Cell::new(false));
    let end = Rc::clone(&has_ended);
    let main_loop = main.loop_();
    let _orders = orders.attach(main_loop, move |()| end.set(true));
    // The compositor only has to wake the loop up.
    let _compositor =
        main_loop.add_io(capture.file().as_raw_fd(), IoFlags::IN | IoFlags::HUP, |_| {});
    let mut started = Some(started);
    let mut caster = Caster {
        capture,
        stream,
        cursor,
        buffers: Vec::new(),
        held: None,
        is_streaming: false,
        format: None,
        next: Instant::now(),
        shown: Shown::Nothing,
        cursor_changed: false,
        settled: Instant::now(),
        number: 0,
    };
    while !has_ended.get() {
        let timeout = caster.timeout();
        main_loop.iterate(timeout);
        loop {
            // A call of PipeWire can add new events.
            let event = events.borrow_mut().pop_front();
            let Some(event) = event else {
                break;
            };
            if matches!(event, Event::State(StreamState::Paused))
                && let Some(started) = started.take()
            {
                let serial = caster.stream.properties().get("object.serial");
                let serial = serial.and_then(|serial| serial.parse().ok());
                started(Stream { node: caster.stream.node_id(), serial, area });
            }
            caster.follow_app(event)?;
        }
        while let Some(event) = caster.capture.next()? {
            if event == capture::Event::End {
                return Ok(());
            }
            caster.follow_compositor(event)?;
        }
        caster.advance();
        caster.capture.flush()?;
    }
    Ok(())
}

fn listen(stream: &StreamRc, shared: Shared) -> Result<pipewire::stream::StreamListener<Shared>> {
    let listener = stream
        .add_local_listener_with_user_data(shared)
        .state_changed(|_, shared, _, state| shared.push(Event::State(state)))
        .param_changed(|stream, shared, id, param| {
            let Some(param) = param.filter(|_| id == ParamType::Format.as_raw()) else {
                return;
            };
            if let Err(error) = accept(stream, shared, param) {
                shared.push(Event::Failed(format!("{error:#}")));
            }
        })
        .add_buffer(|_, shared, buffer| {
            let Some(raw) = NonNull::new(buffer).map(Raw) else {
                return;
            };
            let file = capture::memory(shared.size).ok().filter(|file| {
                #[expect(unsafe_code, reason = "The stream adds this buffer now")]
                unsafe {
                    raw.share(file, shared.size)
                }
            });
            shared.push(match file {
                Some(file) => Event::Added(raw, file),
                None => Event::Failed("A buffer lacks its memory".into()),
            });
        })
        .remove_buffer(|_, shared, buffer| {
            if let Some(raw) = NonNull::new(buffer).map(Raw) {
                shared.push(Event::Removed(raw));
            }
        })
        .register()?;
    Ok(listener)
}

/// Accepts the format of the app, and describes the buffers for it.
fn accept(stream: &PipeWireStream, shared: &mut Shared, param: &Pod) -> Result<()> {
    let mut video = VideoInfoRaw::default();
    video.parse(param).map_err(|_| anyhow!("The app wants an unknown format"))?;
    let size = video.size();
    shared.size = (i32::try_from(size.width)?, i32::try_from(size.height)?);
    shared.push(Event::Format(shared.size));
    let mut params = vec![
        buffers(shared.size)?,
        meta(sys::SPA_META_Header, HEADER)?,
        meta(sys::SPA_META_VideoDamage, DAMAGE)?,
    ];
    if shared.cursor == Cursor::Beside {
        params.push(cursor_meta()?);
    }
    stream.update_params(&mut pods(&params)?)?;
    Ok(())
}

impl Caster {
    /// Returns the longest time until there is something to do without an event.
    fn timeout(&self) -> Timeout {
        let waits_for_time = !self.capture.is_waiting() || self.cursor_changed;
        if self.can_send() && waits_for_time {
            // PipeWire counts in milliseconds, and an early end would only repeat the loop.
            let rest = self.next.saturating_duration_since(Instant::now());
            Timeout::Finite(rest + Duration::from_millis(1))
        } else {
            Timeout::Infinite
        }
    }

    /// Returns true if the app listens, and expects pictures of the present size.
    fn can_send(&self) -> bool {
        self.is_streaming && self.format == Some(self.capture.size())
    }

    /// Prepares for an app that starts to listen, or that expects another size.
    fn start_again(&mut self) {
        self.settled = Instant::now() + SETTLING;
        if self.shown == Shown::ToApp {
            self.shown = Shown::Earlier;
        }
    }

    fn follow_app(&mut self, event: Event) -> Result<()> {
        match event {
            Event::State(StreamState::Streaming) => {
                self.is_streaming = true;
                self.start_again();
            }
            Event::State(StreamState::Paused) => self.is_streaming = false,
            Event::State(StreamState::Connecting) => {}
            Event::State(StreamState::Unconnected) => bail!("PipeWire has ended"),
            Event::State(StreamState::Error(message)) | Event::Failed(message) => {
                bail!("PipeWire reported an error: {message}")
            }
            Event::Format(size) => {
                self.format = Some(size);
                self.start_again();
            }
            Event::Added(raw, file) => {
                let size = self.format.unwrap_or_default();
                let shared = self.capture.buffer(file.as_fd(), size);
                let outdated = Some(Part::whole(size));
                self.buffers.push(Buffer { raw, _file: file, shared, outdated });
            }
            Event::Removed(raw) => {
                if self.held == Some(raw) {
                    self.held = None;
                    self.capture.cancel();
                }
                for buffer in self.buffers.extract_if(.., |buffer| buffer.raw == raw) {
                    buffer.shared.destroy();
                }
            }
        }
        Ok(())
    }

    fn follow_compositor(&mut self, event: capture::Event) -> Result<()> {
        match event {
            capture::Event::Resized(size) => {
                // PipeWire asks the app, and then adds new buffers.
                self.stream.update_params(&mut pods(&[format(size)?])?)?;
            }
            capture::Event::Picture(part) => {
                let Some(raw) = self.held.take() else {
                    return Ok(());
                };
                for buffer in &mut self.buffers {
                    buffer.outdated = (buffer.raw != raw)
                        .then(|| buffer.outdated.map_or(part, |outdated| outdated.with(part)));
                }
                self.shown = Shown::ToApp;
                self.send(raw, Some(part));
                if Instant::now() < self.settled {
                    self.shown = Shown::Earlier;
                    self.next += REPEAT;
                }
            }
            capture::Event::Cursor => self.cursor_changed = true,
            capture::Event::Failed => self.next = Instant::now() + interval(),
            capture::Event::End => {}
        }
        Ok(())
    }

    /// Requests the next picture, and sends a new place of the cursor without one.
    fn advance(&mut self) {
        if !self.can_send() || Instant::now() < self.next {
            return;
        }
        if self.shown == Shown::Earlier {
            // Without a change of the source, the app would not get any picture.
            self.capture.restart();
            self.shown = Shown::Nothing;
        }
        if !self.capture.is_waiting() {
            self.held = self.held.or_else(|| self.take());
            let held = self.buffers.iter().find(|buffer| Some(buffer.raw) == self.held);
            if let Some(buffer) = held {
                self.capture.request(&buffer.shared, buffer.outdated);
            } else {
                // The app has not read the last buffers.
                self.next = Instant::now() + interval();
                return;
            }
        }
        if self.cursor_changed
            && self.shown == Shown::ToApp
            && let Some(raw) = self.take()
        {
            self.send(raw, None);
        }
    }

    /// Takes a free buffer.
    fn take(&self) -> Option<Raw> {
        #[expect(unsafe_code, reason = "Each buffer goes back to the stream or ends with it")]
        let buffer = unsafe { self.stream.dequeue_raw_buffer() };
        NonNull::new(buffer).map(Raw)
    }

    fn send(&mut self, raw: Raw, picture: Option<Part>) {
        self.number += 1;
        let time = clock_gettime(ClockId::Monotonic);
        let content = Content {
            size: self.format.unwrap_or_default(),
            picture,
            pointer: (self.cursor == Cursor::Beside).then(|| self.capture.pointer()),
            time: time.tv_sec * 1_000_000_000 + time.tv_nsec,
            number: self.number,
        };
        #[expect(unsafe_code, reason = "The stream has given this buffer, and gets it back once")]
        unsafe {
            raw.describe(&content);
            self.stream.queue_raw_buffer(raw.0.as_ptr());
        }
        // Without an app that listens, PipeWire has nothing to do.
        let _ = self.stream.trigger_process();
        self.cursor_changed = false;
        self.next = Instant::now() + interval();
    }
}

/// Returns the shortest time between a picture and the next request. The next change of the screen comes a little later,
/// and with the full time, every third refresh of a screen with 60 Hz would be too early for its picture.
fn interval() -> Duration {
    (Duration::from_secs(1) / RATE).saturating_sub(Duration::from_millis(5))
}

fn encode(object: Object) -> Result<Vec<u8>> {
    let encoded = PodSerializer::serialize(Bytes::new(Vec::new()), &Value::Object(object));
    let (bytes, _) =
        encoded.map_err(|error| anyhow!("Could not describe the stream: {error:?}"))?;
    Ok(bytes.into_inner())
}

fn pods(params: &[Vec<u8>]) -> Result<Vec<&Pod>> {
    let pods = params.iter().map(|bytes| Pod::from_bytes(bytes));
    pods.collect::<Option<_>>().context("Could not describe the stream")
}

/// The only format of the pictures, with one size.
fn format((width, height): Size) -> Result<Vec<u8>> {
    let size = Rectangle { width: width.unsigned_abs(), height: height.unsigned_abs() };
    let second = |num| Fraction { num, denom: 1 };
    encode(object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        property!(FormatProperties::MediaType, Id, MediaType::Video),
        property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        property!(FormatProperties::VideoFormat, Id, VideoFormat::BGRx),
        property!(FormatProperties::VideoSize, Rectangle, size),
        // A picture comes only after a change.
        property!(FormatProperties::VideoFramerate, Fraction, second(0)),
        property!(
            FormatProperties::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            second(RATE),
            second(1),
            second(RATE)
        ),
    ))
}

fn number(value: impl TryInto<i32>) -> Result<Value> {
    value.try_into().map(Value::Int).map_err(|_| anyhow!("A size is too large"))
}

fn range(default: i32, min: i32, max: i32) -> Value {
    let range = ChoiceEnum::Range { default, min, max };
    Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), range)))
}

fn buffers((width, height): Size) -> Result<Vec<u8>> {
    let memory = 1 << sys::SPA_DATA_MemFd;
    let memory = ChoiceEnum::Flags { default: memory, flags: vec![memory] };
    let (usual, lowest, highest) = BUFFERS;
    encode(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![
            Property::new(sys::SPA_PARAM_BUFFERS_buffers, range(usual, lowest, highest)),
            Property::new(sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
            Property::new(sys::SPA_PARAM_BUFFERS_size, number(capture::length((width, height))?)?),
            Property::new(sys::SPA_PARAM_BUFFERS_stride, Value::Int(width * PIXEL)),
            Property::new(
                sys::SPA_PARAM_BUFFERS_dataType,
                Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), memory))),
            ),
        ],
    })
}

fn meta_with(kind: u32, size: Value) -> Result<Vec<u8>> {
    encode(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(sys::SPA_PARAM_META_type, Value::Id(pipewire::spa::utils::Id(kind))),
            Property::new(sys::SPA_PARAM_META_size, size),
        ],
    })
}

fn meta(kind: u32, size: usize) -> Result<Vec<u8>> {
    meta_with(kind, number(size)?)
}

fn cursor_meta() -> Result<Vec<u8>> {
    let (smallest, largest) = (i32::try_from(SMALLEST)?, i32::try_from(LARGEST)?);
    meta_with(sys::SPA_META_Cursor, range(largest, smallest, largest))
}
