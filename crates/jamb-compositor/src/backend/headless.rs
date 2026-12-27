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
    screen: GlesTexture,
    damage: OutputDamageTracker,
    output: Output,
    size: (i32, i32),
    pictures: Vec<PathBuf>,
}

impl Headless {
    pub fn new(size: (i32, i32)) -> Result<Self> {
        let mut renderer = renderer()?;
        let screen = renderer
            .create_buffer(Fourcc::Abgr8888, size.into())
            .context("Could not create the virtual screen")?;
        let properties = PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::None,
            make: "Jamb".into(),
            model: "Virtual".into(),
        };
        let output = Output::new("HEADLESS-1".into(), properties);
        let mode = Mode { size: size.into(), refresh: 60_000 };
        output.set_preferred(mode);
        output.change_current_state(Some(mode), Some(Transform::Normal), None, None);
        let damage = OutputDamageTracker::from_output(&output);
        Ok(Self { renderer, screen, damage, output, size, pictures: Vec::new() })
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        &mut self.renderer
    }

    pub fn request_picture(&mut self, path: PathBuf) {
        self.pictures.push(path);
    }

    pub fn draw(&mut self, elements: &mut Elements<'_>, clear: Color32F) -> Result<()> {
        let elements = elements(&mut self.renderer);
        let mut frame = self.renderer.bind(&mut self.screen)?;
        self.damage.render_output(&mut self.renderer, &mut frame, 1, &elements, clear)?;
        if self.pictures.is_empty() {
            return Ok(());
        }
        let area = Rectangle::from_size(self.size.into());
        let copy = self.renderer.copy_framebuffer(&frame, area, Fourcc::Abgr8888)?;
        let pixels = self.renderer.map_texture(&copy)?;
        for path in self.pictures.drain(..) {
            write_picture(&path, self.size, pixels)?;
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
    if let Backend::Headless(headless) = &jamb.backend {
        let output = headless.output.clone();
        jamb.connect_output(&output);
    }
}
