//! The picture behind the windows, and its blurred copy behind the lock screen.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, Result};
use image::imageops::{FilterType, fast_blur};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::texture::{TextureBuffer, TextureRenderElement};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::output::Output;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::channel::{self, Channel, Sender};
use smithay::utils::{Logical, Physical, Rectangle, Size, Transform};

use crate::state::Jamb;

/// The width of the blurred copy. The graphics card enlarges it, which blurs it further.
const BLURRED_WIDTH: u32 = 240;

/// The standard deviation of the blur, in pixels of the blurred copy.
const BLUR: f32 = 5.0;

/// The largest width and height of a file.
const LONGEST_SIDE: u32 = 16_384;

/// The most memory for one file.
const MEMORY: u64 = 1 << 30;

#[derive(Debug)]
pub struct Background {
    /// Requests for the thread that reads the file, or nothing without a picture.
    requests: Option<mpsc::Sender<(String, ScreenSize)>>,
    pictures: BTreeMap<String, Picture>,
}

type ScreenSize = (u32, u32);

/// The picture in the size of one output.
#[derive(Debug)]
struct Picture {
    sharp: Copy,
    blurred: Copy,
}

#[derive(Debug)]
struct Copy {
    buffer: TextureBuffer<GlesTexture>,
    size: Size<i32, Logical>,
}

#[derive(Debug)]
struct Loaded {
    output: String,
    sharp: RgbaImage,
    blurred: RgbaImage,
}

impl Background {
    /// Starts the thread that reads the file.
    pub fn new(events: &LoopHandle<'static, Jamb>, path: Option<PathBuf>) -> Self {
        let requests = path.and_then(|path| {
            let (sender, pictures) = channel::channel();
            listen(events, pictures)
                .inspect_err(|error| tracing::error!("Could not load a picture: {error}"))
                .ok()?;
            let (requests, receiver) = mpsc::channel();
            thread::spawn(move || work(&path, &receiver, &sender));
            Some(requests)
        });
        Self { requests, pictures: BTreeMap::new() }
    }

    /// Loads the picture for an output with a new size.
    pub fn request(&self, output: &Output) {
        if let (Some(requests), Some(mode)) = (&self.requests, output.current_mode())
            && let (Ok(width), Ok(height)) = (mode.size.w.try_into(), mode.size.h.try_into())
        {
            // The thread ends only with the compositor.
            let _ = requests.send((output.name(), (width, height)));
        }
    }

    pub fn forget(&mut self, output: &Output) {
        self.pictures.remove(&output.name());
    }

    pub fn sharp(&self, output: &Output, area: Size<i32, Physical>, scale: f64) -> Option<Element> {
        let picture = self.pictures.get(&output.name())?;
        Some(element(&picture.sharp, area, scale, 1.0))
    }

    pub fn blurred(
        &self,
        output: &Output,
        area: Size<i32, Physical>,
        scale: f64,
        opacity: f32,
    ) -> Option<Element> {
        let picture = self.pictures.get(&output.name())?;
        Some(element(&picture.blurred, area, scale, opacity))
    }
}

pub type Element = TextureRenderElement<GlesTexture>;

/// Covers an area at the top left of an output with a picture.
fn element(copy: &Copy, area: Size<i32, Physical>, scale: f64, opacity: f32) -> Element {
    // Rounding down would leave a line without the picture at the edges.
    let size = area.to_f64().to_logical(scale).to_i32_ceil();
    let source = Rectangle::from_size(copy.size.to_f64());
    TextureRenderElement::from_texture_buffer(
        (0.0, 0.0),
        &copy.buffer,
        Some(opacity),
        Some(source),
        Some(size),
        Kind::Unspecified,
    )
}

fn listen(events: &LoopHandle<'static, Jamb>, pictures: Channel<Loaded>) -> Result<()> {
    let inserted = events.insert_source(pictures, |event, (), jamb| {
        if let channel::Event::Msg(loaded) = event {
            let output = loaded.output.clone();
            match upload(jamb.backend.renderer(), &loaded) {
                Ok(picture) => {
                    let known = jamb.space.outputs().any(|other| other.name() == output);
                    if known {
                        jamb.background.pictures.insert(output, picture);
                        jamb.queue_draw();
                    }
                }
                Err(error) => tracing::warn!("Could not show the background picture: {error}"),
            }
        }
    });
    inserted.map_err(|error| error.error)?;
    Ok(())
}

fn upload(renderer: &mut GlesRenderer, loaded: &Loaded) -> Result<Picture> {
    let mut copy = |image: &RgbaImage| {
        let size = (i32::try_from(image.width())?, i32::try_from(image.height())?);
        // Fourcc names the bytes from the last to the first.
        let format = Fourcc::Abgr8888;
        let buffer = TextureBuffer::from_memory(
            renderer,
            image,
            format,
            size,
            false,
            1,
            Transform::Normal,
            Some(vec![Rectangle::from_size(size.into())]),
        )?;
        anyhow::Ok(Copy { buffer, size: size.into() })
    };
    Ok(Picture { sharp: copy(&loaded.sharp)?, blurred: copy(&loaded.blurred)? })
}

fn work(path: &Path, requests: &mpsc::Receiver<(String, ScreenSize)>, loaded: &Sender<Loaded>) {
    while let Ok(first) = requests.recv() {
        // A window that changes its size sends many requests, and only the last one matters.
        let latest: BTreeMap<_, _> = std::iter::once(first).chain(requests.try_iter()).collect();
        for (output, size) in latest {
            match read(path) {
                Ok(image) => {
                    let (sharp, blurred) = prepare(&image, size);
                    let _ = loaded.send(Loaded { output, sharp, blurred });
                }
                Err(error) => tracing::warn!("Could not read the background picture: {error:#}"),
            }
        }
    }
}

fn read(path: &Path) -> Result<DynamicImage> {
    let name = || path.display().to_string();
    let mut reader = ImageReader::open(path).with_context(name)?.with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(LONGEST_SIDE);
    limits.max_image_height = Some(LONGEST_SIDE);
    limits.max_alloc = Some(MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().with_context(name)?;
    // A camera stores in the file how it was held.
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder).with_context(name)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// Fills the screen with the middle of the picture. The second result is the blurred copy.
fn prepare(image: &DynamicImage, (width, height): ScreenSize) -> (RgbaImage, RgbaImage) {
    let mut sharp = image.resize_to_fill(width, height, FilterType::CatmullRom).into_rgba8();
    for pixel in sharp.pixels_mut() {
        pixel.0[3] = u8::MAX;
    }
    let short = (BLURRED_WIDTH * height / width).max(1);
    let small = image::imageops::resize(&sharp, BLURRED_WIDTH, short, FilterType::Triangle);
    let blurred = fast_blur(&small, BLUR);
    (sharp, blurred)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// The left half is black, and the right one is white.
    fn halves(width: u32, height: u32) -> DynamicImage {
        let color = |x, _| if x < width / 2 { Rgba([0, 0, 0, 255]) } else { Rgba([255; 4]) };
        RgbaImage::from_fn(width, height, color).into()
    }

    #[test]
    fn a_picture_fills_the_screen_from_its_middle() {
        let (sharp, blurred) = prepare(&halves(400, 400), (480, 270));
        assert_eq!(sharp.dimensions(), (480, 270));
        assert_eq!(blurred.dimensions(), (240, 135));
        assert_eq!(sharp.get_pixel(200, 100).0, [0, 0, 0, 255]);
        assert_eq!(sharp.get_pixel(280, 100).0, [255; 4]);
    }

    #[test]
    fn the_blurred_copy_has_no_edges() {
        let (_, blurred) = prepare(&halves(480, 270), (480, 270));
        let row: Vec<u8> = (0..240).map(|x| blurred.get_pixel(x, 60).0[0]).collect();
        assert!(row.windows(2).all(|pair| pair[1].abs_diff(pair[0]) < 30), "{row:?}");
        assert!(row[60] < 5 && row[180] > 250, "{row:?}");
    }

    #[test]
    fn a_transparent_picture_becomes_opaque() {
        let image = RgbaImage::from_pixel(20, 20, Rgba([10, 20, 30, 0])).into();
        let (sharp, blurred) = prepare(&image, (40, 20));
        assert!(sharp.pixels().chain(blurred.pixels()).all(|pixel| pixel.0[3] == 255));
    }

    #[test]
    fn a_file_without_a_picture_is_a_mistake() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("text.png");
        std::fs::write(&path, "This is not a picture").unwrap();
        assert!(read(&path).is_err());
        assert!(read(&folder.path().join("missing.png")).is_err());
    }
}
