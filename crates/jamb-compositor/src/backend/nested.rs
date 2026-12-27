//! A window inside another desktop.

use anyhow::{Result, anyhow};
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent, WinitEventLoop, WinitGraphicsBackend};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::utils::{Physical, Size, Transform};

use super::{Backend, Elements};
use crate::state::Jamb;

pub struct Nested {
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
        let (window, events) = winit::init::<GlesRenderer>()
            .map_err(|error| anyhow!("Could not open a window: {error}"))?;
        window.window().set_title("Jamb");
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
        Ok(Self { window, events: Some(events), damage, output })
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        self.window.renderer()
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
            WinitEvent::Focus(_) => {}
        });
        inserted.map_err(|error| error.error)?;
    }
    jamb.connect_output(&output);
    Ok(())
}
