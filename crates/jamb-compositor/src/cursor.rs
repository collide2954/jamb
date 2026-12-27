//! The images of the cursor theme.

use std::collections::HashMap;
use std::{env, fs};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::input::pointer::CursorIcon;
use smithay::utils::{Logical, Point, Transform};
use xcursor::CursorTheme;
use xcursor::parser::{Image, parse_xcursor};

#[derive(Clone, Debug)]
pub struct Picture {
    pub buffer: MemoryRenderBuffer,
    pub hotspot: Point<i32, Logical>,
}

pub struct Cursors {
    theme: CursorTheme,
    size: u32,
    pictures: HashMap<(CursorIcon, i32), Option<Picture>>,
}

impl std::fmt::Debug for Cursors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cursors").field("size", &self.size).finish_non_exhaustive()
    }
}

impl Cursors {
    pub fn load() -> Self {
        let theme = env::var("XCURSOR_THEME").unwrap_or_else(|_| "Adwaita".into());
        let size = env::var("XCURSOR_SIZE").ok().and_then(|size| size.parse().ok()).unwrap_or(24);
        Self { theme: CursorTheme::load(&theme), size, pictures: HashMap::new() }
    }

    /// Returns the first image of a cursor, or the default cursor if the theme lacks this one.
    pub fn picture(&mut self, icon: CursorIcon, scale: i32) -> Option<Picture> {
        if !self.pictures.contains_key(&(icon, scale)) {
            let picture = self.read(icon, scale);
            self.pictures.insert((icon, scale), picture);
        }
        let picture = self.pictures.get(&(icon, scale)).cloned().flatten();
        if picture.is_none() && icon != CursorIcon::Default {
            return self.picture(CursorIcon::Default, scale);
        }
        picture
    }

    fn read(&self, icon: CursorIcon, scale: i32) -> Option<Picture> {
        let mut names = std::iter::once(icon.name()).chain(icon.alt_names().iter().copied());
        let path = names.find_map(|name| self.theme.load_icon(name))?;
        let images = parse_xcursor(&fs::read(path).ok()?)?;
        let size = self.size * scale.unsigned_abs();
        let image: Image = images.into_iter().min_by_key(|image| image.size.abs_diff(size))?;
        let length = |pixels: u32| i32::try_from(pixels).ok();
        let buffer = MemoryRenderBuffer::from_slice(
            &image.pixels_rgba,
            Fourcc::Abgr8888,
            (length(image.width)?, length(image.height)?),
            scale,
            Transform::Normal,
            None,
        );
        let hotspot = (length(image.xhot)? / scale, length(image.yhot)? / scale).into();
        Some(Picture { buffer, hotspot })
    }
}
