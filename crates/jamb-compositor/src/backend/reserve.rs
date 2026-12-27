//! The keys that the outer desktop would keep for itself, such as all those with Super.

use anyhow::{Context, Result, bail};
use smithay::reexports::winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use smithay::reexports::winit::window::Window;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Manager,
    zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1 as Inhibitor,
};

/// The keys belong to the window as long as this value exists.
pub struct Keys {
    _inhibitor: Inhibitor,
    _queue: EventQueue<Events>,
}

struct Events;

/// Asks the outer desktop for all keys. GNOME shows a question to the user.
#[expect(unsafe_code, reason = "The window and its connection live longer than the result")]
pub fn keys(window: &Window) -> Result<Keys> {
    let (display, surface) = (window.display_handle()?.as_raw(), window.window_handle()?.as_raw());
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) =
        (display, surface)
    else {
        bail!("It does not use Wayland");
    };
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let pointer = surface.surface.as_ptr().cast();
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), pointer) }?;
    let surface = WlSurface::from_id(&connection, id)?;

    let (globals, queue) = registry_queue_init::<Events>(&connection)?;
    let handle = queue.handle();
    let seat: WlSeat = globals.bind(&handle, 1..=1, ()).context("It has no keyboard")?;
    let manager: Manager = globals.bind(&handle, 1..=1, ()).context("It lacks the protocol")?;
    let inhibitor = manager.inhibit_shortcuts(&surface, &seat, &handle, ());
    connection.flush()?;
    Ok(Keys { _inhibitor: inhibitor, _queue: queue })
}

impl Dispatch<WlRegistry, GlobalListContents> for Events {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Events: ignore WlSeat);
delegate_noop!(Events: Manager);
delegate_noop!(Events: ignore Inhibitor);
