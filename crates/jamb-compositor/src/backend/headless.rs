//! A virtual screen for tests.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use smithay::backend::allocator::Fourcc;
use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, Color32F, ExportMem, Offscreen};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::utils::{Rectangle, Transform};

use super::{Backend, Elements};
use crate::state::Jamb;

#[derive(Debug)]
pub struct Headless {
    renderer: GlesRenderer,
    screens: Vec<Screen>,
}

#[derive(Debug)]
struct Screen {
    texture: GlesTexture,
    damage: OutputDamageTracker,
    output: Output,
    size: (i32, i32),
    pictures: Vec<PathBuf>,
}

impl Headless {
    pub fn new(size: (i32, i32)) -> Result<Self> {
        let mut headless = Self { renderer: renderer()?, screens: Vec::new() };
        headless.connect("HEADLESS-1", size)?;
        Ok(headless)
    }

    fn connect(&mut self, name: &str, size: (i32, i32)) -> Result<Output> {
        let texture = self
            .renderer
            .create_buffer(Fourcc::Abgr8888, size.into())
            .context("Could not create the virtual screen")?;
        let properties = PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::None,
            make: "Jamb".into(),
            model: "Virtual".into(),
        };
        let output = Output::new(name.into(), properties);
        let mode = Mode { size: size.into(), refresh: 60_000 };
        output.set_preferred(mode);
        output.change_current_state(Some(mode), Some(Transform::Normal), None, None);
        let damage = OutputDamageTracker::from_output(&output);
        let screen = Screen { texture, damage, output: output.clone(), size, pictures: Vec::new() };
        self.screens.push(screen);
        Ok(output)
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        &mut self.renderer
    }

    pub fn request_picture(&mut self, path: PathBuf, output: Option<&str>) {
        let wanted = |screen: &&mut Screen| output.is_none_or(|name| screen.output.name() == name);
        if let Some(screen) = self.screens.iter_mut().find(wanted) {
            screen.pictures.push(path);
        }
    }

    pub fn draw(
        &mut self,
        output: &Output,
        elements: &mut Elements<'_>,
        clear: Color32F,
    ) -> Result<()> {
        let screen = self.screens.iter_mut().find(|screen| screen.output == *output);
        let screen = screen.context("The virtual screen is not connected")?;
        let elements = elements(&mut self.renderer);
        let mut frame = self.renderer.bind(&mut screen.texture)?;
        screen.damage.render_output(&mut self.renderer, &mut frame, 1, &elements, clear)?;
        if screen.pictures.is_empty() {
            return Ok(());
        }
        let area = Rectangle::from_size(screen.size.into());
        let copy = self.renderer.copy_framebuffer(&frame, area, Fourcc::Abgr8888)?;
        let pixels = self.renderer.map_texture(&copy)?;
        for path in screen.pictures.drain(..) {
            write_picture(&path, screen.size, pixels)?;
        }
        Ok(())
    }
}

#[expect(unsafe_code, reason = "EGL is a C library, and this is the only context of the thread")]
fn renderer() -> Result<GlesRenderer> {
    let device = EGLDevice::enumerate()?.next().context("There is no graphics device")?;
    let display = unsafe { EGLDisplay::new(device) }?;
    let context = EGLContext::new(&display)?;
    Ok(unsafe { GlesRenderer::new(context) }?)
}

/// Writes the file under another name first, so that a reader never gets a part of it.
fn write_picture(path: &Path, (width, height): (i32, i32), pixels: &[u8]) -> Result<()> {
    let part = path.with_extension("part");
    let file =
        File::create(&part).with_context(|| format!("Could not write {}", part.display()))?;
    let mut encoder =
        png::Encoder::new(BufWriter::new(file), width.unsigned_abs(), height.unsigned_abs());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    std::fs::rename(&part, path)?;
    Ok(())
}

pub fn start(jamb: &mut Jamb) {
    if let Backend::Headless(headless) = &jamb.backend
        && let Some(screen) = headless.screens.first()
    {
        let output = screen.output.clone();
        jamb.connect_output(&output);
    }
}

impl Jamb {
    /// Connects a virtual screen, or disconnects it without a size.
    pub fn change_monitor(&mut self, name: &str, size: Option<(i32, i32)>) {
        let Backend::Headless(headless) = &mut self.backend else {
            return;
        };
        if let Some(size) = size {
            match headless.connect(name, size) {
                Ok(output) => self.connect_output(&output),
                Err(error) => tracing::warn!("Could not add a screen: {error:#}"),
            }
        } else if let Some(index) = headless.screens.iter().position(|s| s.output.name() == name) {
            let screen = headless.screens.remove(index);
            self.disconnect_output(&screen.output);
        }
    }
}
