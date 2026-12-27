//! A window inside another desktop.

use anyhow::{Result, anyhow};
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent, WinitEventLoop, WinitGraphicsBackend};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::winit::dpi::LogicalSize;
use smithay::reexports::winit::platform::wayland::WindowAttributesExtWayland;
use smithay::reexports::winit::window::Window;
use smithay::utils::{Physical, Size, Transform};

use super::reserve::{self, Keys};
use super::{Backend, Elements};
use crate::state::Jamb;

pub struct Nested {
    /// The keys of the outer desktop, after the first focus. They belong to the window, so this field ends before it.
    keys: Option<Result<Keys>>,
    window: WinitGraphicsBackend<GlesRenderer>,
    events: Option<WinitEventLoop>,
    damage: OutputDamageTracker,
    output: Output,
}

impl std::fmt::Debug for Nested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nested").field("output", &self.output).finish_non_exhaustive()
    }
}

impl Nested {
    pub fn new() -> Result<Self> {
        let attributes = Window::default_attributes()
            .with_inner_size(LogicalSize::new(1280.0, 800.0))
            .with_title("Jamb")
            .with_name("jamb", "");
        let (window, events) = winit::init_from_attributes::<GlesRenderer>(attributes)
            .map_err(|error| anyhow!("Could not open a window: {error}"))?;
        let properties = PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Jamb".into(),
            model: "Window".into(),
        };
        let output = Output::new("WINDOW-1".into(), properties);
        let mode = mode(window.window_size());
        output.set_preferred(mode);
        // OpenGL counts the rows of a window from the bottom.
        output.change_current_state(Some(mode), Some(Transform::Flipped180), None, None);
        let damage = OutputDamageTracker::from_output(&output);
        // Jamb draws the pointer itself.
        window.window().set_cursor_visible(false);
        Ok(Self { keys: None, window, events: Some(events), damage, output })
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        self.window.renderer()
    }

    /// Asks for the keys once. Before the first focus, the outer desktop might not know the window yet.
    fn reserve_keys(&mut self) {
        let window = self.window.window();
        let keys = self.keys.get_or_insert_with(|| reserve::keys(window));
        if let Err(error) = keys {
            tracing::warn!("The outer desktop keeps some keys: {error:#}");
        }
    }

    pub fn draw(&mut self, elements: &mut Elements<'_>, clear: Color32F) -> Result<()> {
        let elements = elements(self.window.renderer());
        let age = self.window.buffer_age().unwrap_or(0);
        let damage = {
            let (renderer, mut frame) = self.window.bind()?;
            let result = self.damage.render_output(renderer, &mut frame, age, &elements, clear)?;
            result.damage.cloned()
        };
        if let Some(damage) = damage {
            self.window.submit(Some(&damage))?;
        }
        Ok(())
    }
}

fn mode(size: Size<i32, Physical>) -> Mode {
    Mode { size, refresh: 60_000 }
}

pub fn start(jamb: &mut Jamb) -> Result<()> {
    let Backend::Window(nested) = &mut jamb.backend else {
        return Ok(());
    };
    let output = nested.output.clone();
    if let Some(events) = nested.events.take() {
        let output = output.clone();
        let inserted = jamb.events.insert_source(events, move |event, (), jamb| match event {
            WinitEvent::Resized { size, .. } => {
                output.change_current_state(Some(mode(size)), None, None, None);
                jamb.output_changed(&output);
            }
            WinitEvent::Input(event) => jamb.handle_input(event),
            WinitEvent::Redraw => jamb.queue_draw(),
            WinitEvent::CloseRequested => jamb.signal.stop(),
            WinitEvent::Focus(true) => {
                if let Backend::Window(nested) = &mut jamb.backend {
                    nested.reserve_keys();
                }
            }
            WinitEvent::Focus(false) => {}
        });
        inserted.map_err(|error| error.error)?;
    }
    jamb.connect_output(&output);
    Ok(())
}
