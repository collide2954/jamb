//! The volumes and the devices for the sound.
//!
//! PipeWire reports them, and `wpctl` changes them. `WirePlumber` stores the volume of a device, so a change must go
//! through it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;
use std::{io, thread};

use anyhow::Result;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use jamb_status::{light, wpctl};
use pipewire::context::ContextRc;
use pipewire::core::CoreRc;
use pipewire::main_loop::MainLoopRc;
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::node::{Node as Remote, NodeChangeMask, NodeListener};
use pipewire::registry::{GlobalObject, RegistryRc};
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::{Object, Pod, Value, ValueArray};
use pipewire::spa::sys;
use pipewire::spa::utils::dict::DictRef;
use pipewire::types::ObjectType;

/// The time until the next try after the end of a connection.
const PAUSE: Duration = Duration::from_secs(1);

/// The number of answers until the first state is complete: one for the objects, and one for their volumes.
const ROUNDS: u8 = 2;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sound {
    pub outputs: Vec<Node>,
    pub inputs: Vec<Node>,
    /// The apps that play something.
    pub apps: Vec<Node>,
}

/// A device, or the sound of an app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: u32,
    pub name: String,
    /// The title of a song or a page, or nothing for a device.
    pub media: String,
    /// The volume, which can be above 100.
    pub percent: u8,
    pub muted: bool,
    /// Each new sound goes to this device, or comes from it.
    pub is_default: bool,
}

impl Sound {
    /// Returns the present output.
    pub fn output(&self) -> Option<&Node> {
        self.outputs.iter().find(|node| node.is_default)
    }

    /// Returns the present microphone.
    pub fn input(&self) -> Option<&Node> {
        self.inputs.iter().find(|node| node.is_default)
    }
}

/// A change of a node with this number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Volume(u32, u8),
    Mute(u32, bool),
    Default(u32),
}

impl Change {
    pub fn apply(self) -> io::Result<()> {
        match self {
            Self::Volume(id, percent) => {
                wpctl::run(&["set-volume", &id.to_string(), &format!("{percent}%")])
            }
            Self::Mute(id, muted) => {
                wpctl::run(&["set-mute", &id.to_string(), if muted { "1" } else { "0" }])
            }
            Self::Default(id) => wpctl::run(&["set-default", &id.to_string()]),
        }?;
        Ok(())
    }
}

/// Returns the present state and then each new one. Without PipeWire, the state is empty.
pub fn watch() -> UnboundedReceiver<Sound> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        pipewire::init();
        // PipeWire can start later, and again after a crash.
        while !sender.is_closed() {
            let _ = follow(&sender);
            if sender.unbounded_send(Sound::default()).is_err() {
                return;
            }
            thread::sleep(PAUSE);
        }
    });
    receiver
}

/// Reports the state until the connection ends.
fn follow(sender: &UnboundedSender<Sound>) -> Result<()> {
    let main = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let model = Rc::new(Model::new(core.clone(), sender.clone()));

    let _core_events = core
        .add_listener_local()
        .done({
            let (model, main) = (Rc::clone(&model), main.clone());
            move |_, _| {
                if !model.finish_round() {
                    main.quit();
                }
            }
        })
        .error({
            let main = main.clone();
            move |id, _, _, _| {
                // An error of another object belongs to a node that has just ended.
                if id == 0 {
                    main.quit();
                }
            }
        })
        .register();
    let _registry_events = registry
        .add_listener_local()
        .global({
            let (model, registry) = (Rc::clone(&model), registry.clone());
            move |object| model.add(&registry, object)
        })
        .global_remove({
            let model = Rc::clone(&model);
            move |id| model.remove(id)
        })
        .register();
    model.request_round();
    main.run();
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Output,
    Input,
    App,
}

/// What is known about a node.
#[derive(Clone, Debug)]
struct Entry {
    kind: Kind,
    /// The name inside PipeWire, which does not change after a restart.
    key: String,
    name: String,
    media: String,
    volume: Option<u8>,
    muted: bool,
}

/// The objects of PipeWire. The callbacks of one loop use it, and none of them runs inside another one.
struct Model {
    core: CoreRc,
    sender: UnboundedSender<Sound>,
    entries: RefCell<BTreeMap<u32, Entry>>,
    /// The names of the present output and the present microphone.
    defaults: RefCell<(String, String)>,
    /// The connections to the objects, which end with these values.
    remotes: RefCell<BTreeMap<u32, (Remote, NodeListener)>>,
    metadata: RefCell<Option<(u32, Metadata, MetadataListener)>>,
    rounds: Cell<u8>,
    /// PipeWire has not answered the last request yet.
    waits: Cell<bool>,
    last: RefCell<Option<Sound>>,
}

impl Model {
    fn new(core: CoreRc, sender: UnboundedSender<Sound>) -> Self {
        Self {
            core,
            sender,
            entries: RefCell::default(),
            defaults: RefCell::default(),
            remotes: RefCell::default(),
            metadata: RefCell::default(),
            rounds: Cell::new(ROUNDS),
            waits: Cell::new(false),
            last: RefCell::default(),
        }
    }

    /// Requests an answer, which comes after all events before it. One report is then enough for all of them.
    fn request_round(&self) {
        if !self.waits.get() && self.core.sync(0).is_ok() {
            self.waits.set(true);
        }
    }

    /// Reports the state after an answer. The result is false if nobody listens.
    fn finish_round(&self) -> bool {
        self.waits.set(false);
        let rounds = self.rounds.get().saturating_sub(1);
        self.rounds.set(rounds);
        if rounds > 0 {
            self.request_round();
            return true;
        }
        let sound = sound(&self.entries.borrow(), &self.defaults.borrow());
        let mut last = self.last.borrow_mut();
        if last.as_ref() == Some(&sound) {
            return true;
        }
        *last = Some(sound.clone());
        self.sender.unbounded_send(sound).is_ok()
    }

    fn add(self: &Rc<Self>, registry: &RegistryRc, object: &GlobalObject<&DictRef>) {
        let Some(properties) = object.props else {
            return;
        };
        match object.type_ {
            ObjectType::Node => {
                let class = properties.get("media.class").unwrap_or_default();
                if let Some(kind) = kind(class)
                    && let Ok(remote) = registry.bind::<Remote, _>(object)
                {
                    self.add_node(object.id, kind, properties, remote);
                }
            }
            ObjectType::Metadata if properties.get("metadata.name") == Some("default") => {
                if let Ok(metadata) = registry.bind::<Metadata, _>(object) {
                    let model = Rc::downgrade(self);
                    let property =
                        move |_, key: Option<&str>, _: Option<&str>, value: Option<&str>| {
                            if let Some(model) = model.upgrade() {
                                model.set_default(key, value);
                            }
                            0
                        };
                    let events = metadata.add_listener_local().property(property).register();
                    *self.metadata.borrow_mut() = Some((object.id, metadata, events));
                }
            }
            _ => {}
        }
    }

    fn add_node(self: &Rc<Self>, id: u32, kind: Kind, properties: &DictRef, remote: Remote) {
        let mut entry = Entry {
            kind,
            key: String::new(),
            name: String::new(),
            media: String::new(),
            volume: None,
            muted: false,
        };
        entry.read_names(|key| properties.get(key));
        self.entries.borrow_mut().insert(id, entry);
        let (names, volumes) = (Rc::downgrade(self), Rc::downgrade(self));
        let events = remote
            .add_listener_local()
            .info(move |info| {
                // The registry has only a part of the properties. An event about something else has none.
                let properties =
                    info.props().filter(|_| info.change_mask().contains(NodeChangeMask::PROPS));
                if let (Some(model), Some(properties)) = (names.upgrade(), properties) {
                    model.change(id, |entry| entry.read_names(|key| properties.get(key)));
                }
            })
            .param(move |_, _, _, _, param| {
                let level = param.and_then(read_level);
                if let (Some(model), Some((volume, muted))) = (volumes.upgrade(), level) {
                    model.change(id, |entry| {
                        entry.volume = volume.or(entry.volume);
                        entry.muted = muted.unwrap_or(entry.muted);
                    });
                }
            })
            .register();
        remote.subscribe_params(&[ParamType::Props]);
        self.remotes.borrow_mut().insert(id, (remote, events));
        self.request_round();
    }

    fn change(&self, id: u32, change: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self.entries.borrow_mut().get_mut(&id) {
            change(entry);
        }
        self.request_round();
    }

    fn remove(&self, id: u32) {
        self.entries.borrow_mut().remove(&id);
        self.remotes.borrow_mut().remove(&id);
        let mut metadata = self.metadata.borrow_mut();
        if metadata.as_ref().is_some_and(|(present, ..)| *present == id) {
            *metadata = None;
        }
        self.request_round();
    }

    fn set_default(&self, key: Option<&str>, value: Option<&str>) {
        let name = value.and_then(name_in).unwrap_or_default();
        let mut defaults = self.defaults.borrow_mut();
        match key {
            Some("default.audio.sink") => defaults.0 = name,
            Some("default.audio.source") => defaults.1 = name,
            // Without a key, all values are gone.
            None => *defaults = Default::default(),
            Some(_) => return,
        }
        self.request_round();
    }
}

impl Entry {
    fn read_names<'a>(&mut self, get: impl Fn(&str) -> Option<&'a str>) {
        let first = |keys: &[&str]| {
            keys.iter().find_map(|key| get(key).filter(|text| !text.trim().is_empty()))
        };
        let names: &[&str] = match self.kind {
            Kind::Output | Kind::Input => &["node.description", "node.nick", "node.name"],
            Kind::App => &["application.name", "node.description", "node.name"],
        };
        self.key = get("node.name").unwrap_or_default().into();
        self.name = first(names).unwrap_or("Unknown").into();
        if self.kind == Kind::App {
            self.media = first(&["media.name"]).unwrap_or_default().into();
        }
    }
}

fn kind(class: &str) -> Option<Kind> {
    match class {
        "Audio/Sink" => Some(Kind::Output),
        // A filter against noise is a virtual one.
        "Audio/Source" | "Audio/Source/Virtual" => Some(Kind::Input),
        "Stream/Output/Audio" => Some(Kind::App),
        _ => None,
    }
}

/// Returns the lists in the order in which the nodes appeared.
fn sound(entries: &BTreeMap<u32, Entry>, defaults: &(String, String)) -> Sound {
    let nodes = |kind: Kind, default: &str| {
        let nodes = entries.iter().filter(|(_, entry)| entry.kind == kind);
        let nodes = nodes.filter_map(|(id, entry)| {
            Some(Node {
                id: *id,
                name: entry.name.clone(),
                media: entry.media.clone(),
                percent: entry.volume?,
                muted: entry.muted,
                is_default: !default.is_empty() && entry.key == default,
            })
        });
        nodes.collect()
    };
    Sound {
        outputs: nodes(Kind::Output, &defaults.0),
        inputs: nodes(Kind::Input, &defaults.1),
        apps: nodes(Kind::App, ""),
    }
}

/// Reads a value such as `{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo"}`.
fn name_in(value: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(value).ok()?;
    Some(value.get("name")?.as_str()?.to_owned())
}

/// Reads the volume and whether it is off. PipeWire can send only one of them.
fn read_level(param: &Pod) -> Option<(Option<u8>, Option<bool>)> {
    let (_, value) = PodDeserializer::deserialize_any_from(param.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    Some(level(&object))
}

fn level(object: &Object) -> (Option<u8>, Option<bool>) {
    let get = |key| object.properties.iter().find(|property| property.key == key);
    let volume = match get(sys::SPA_PROP_channelVolumes).map(|property| &property.value) {
        // The user hears the volume as the cube root of the factor.
        Some(Value::ValueArray(ValueArray::Float(channels))) => {
            channels.first().map(|factor| light::percent(factor.cbrt()))
        }
        _ => None,
    };
    let muted = match get(sys::SPA_PROP_mute).map(|property| &property.value) {
        Some(Value::Bool(muted)) => Some(*muted),
        _ => None,
    };
    (volume, muted)
}
