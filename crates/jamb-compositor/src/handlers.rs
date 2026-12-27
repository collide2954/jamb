//! The Wayland protocols that need little code.

use std::os::fd::OwnedFd;
use std::time::Duration;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::PopupKind;
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client as WaylandClient, Resource};
use smithay::utils::Transform;
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, get_parent, is_sync_subsurface,
    send_surface_state, with_states,
};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::fractional_scale::{FractionalScaleHandler, with_fractional_scale};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    set_data_device_focus,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::{
    delegate_compositor, delegate_cursor_shape, delegate_data_device, delegate_dmabuf,
    delegate_fractional_scale, delegate_idle_inhibit, delegate_output, delegate_primary_selection,
    delegate_seat, delegate_shm, delegate_single_pixel_buffer, delegate_viewporter,
    delegate_xdg_activation,
};

use crate::state::{Client, Jamb};

/// The time in which a program can use an activation token.
const ACTIVATION: Duration = Duration::from_secs(10);

impl CompositorHandler for Jamb {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.protocols.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a WaylandClient) -> &'a CompositorClientState {
        #[expect(
            clippy::expect_used,
            reason = "The compositor inserts every client with this data"
        )]
        &client.get_data::<Client>().expect("a client of this compositor").compositor
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        #[expect(clippy::cast_possible_truncation, reason = "The scale is at most 4")]
        let scale = self.settings.scale.ceil() as i32;
        with_states(surface, |states| {
            send_surface_state(surface, states, scale, Transform::Normal);
        });
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.popups.commit(surface);
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(&root) {
                if !popup.is_initial_configure_sent()
                    && let Err(error) = popup.send_configure()
                {
                    tracing::warn!("Could not configure a menu: {error}");
                }
            } else {
                self.commit_toplevel(&root);
            }
        }
        self.queue_draw();
    }
}

impl BufferHandler for Jamb {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for Jamb {
    fn shm_state(&self) -> &ShmState {
        &self.protocols.shm
    }
}

impl DmabufHandler for Jamb {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.protocols.dmabuf
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        if self.backend.accepts(&dmabuf) {
            if let Err(error) = notifier.successful::<Self>() {
                tracing::warn!("Could not accept a buffer: {error}");
            }
        } else {
            notifier.failed();
        }
    }
}

impl SeatHandler for Jamb {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.protocols.seat
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|surface| self.display.get_client(surface.id()).ok());
        set_data_device_focus(&self.display, seat, client.clone());
        set_primary_focus(&self.display, seat, client);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor = image;
        self.queue_draw();
    }
}

impl TabletSeatHandler for Jamb {}

impl SelectionHandler for Jamb {
    type SelectionUserData = ();
}

impl DataDeviceHandler for Jamb {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.protocols.data_device
    }
}

impl ClientDndGrabHandler for Jamb {
    fn started(
        &mut self,
        _source: Option<WlDataSource>,
        icon: Option<WlSurface>,
        _seat: Seat<Self>,
    ) {
        self.drag_icon = icon;
        self.queue_draw();
    }

    fn dropped(&mut self, _target: Option<WlSurface>, _validated: bool, _seat: Seat<Self>) {
        self.drag_icon = None;
        self.queue_draw();
    }
}

impl ServerDndGrabHandler for Jamb {
    fn send(&mut self, _mime_type: String, _file: OwnedFd, _seat: Seat<Self>) {}
}

impl PrimarySelectionHandler for Jamb {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.protocols.primary_selection
    }
}

impl OutputHandler for Jamb {}

impl FractionalScaleHandler for Jamb {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        with_states(&surface, |states| {
            with_fractional_scale(states, |scale| scale.set_preferred_scale(self.settings.scale));
        });
    }
}

impl XdgActivationHandler for Jamb {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.protocols.activation
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        // A token is valid only if it follows from a key or a button.
        data.serial.is_some()
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        if data.timestamp.elapsed() < ACTIVATION
            && let Some(id) = self.id_of(&surface)
        {
            self.desk.focus(id);
            self.arrange();
        }
        self.protocols.activation.remove_token(&token);
    }
}

delegate_compositor!(Jamb);
delegate_shm!(Jamb);
delegate_dmabuf!(Jamb);
delegate_seat!(Jamb);
delegate_data_device!(Jamb);
delegate_primary_selection!(Jamb);
delegate_output!(Jamb);
delegate_viewporter!(Jamb);
delegate_fractional_scale!(Jamb);
delegate_cursor_shape!(Jamb);
delegate_single_pixel_buffer!(Jamb);
delegate_xdg_activation!(Jamb);
delegate_idle_inhibit!(Jamb);
