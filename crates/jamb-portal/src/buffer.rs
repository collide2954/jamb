//! The buffers of a stream. PipeWire uses pointers for them, so all code with pointers is here.

#![expect(unsafe_code, reason = "The bindings lack safe functions for the metadata")]

use std::fs::File;
use std::os::fd::AsRawFd;
use std::ptr::NonNull;

use pipewire::spa::buffer::meta::MetaHeader;
use pipewire::spa::sys;
use pipewire::sys::pw_buffer;

use crate::capture::{Image, PIXEL, Part, Pointer, Size};

/// The bytes of the metadata in each buffer.
pub const HEADER: usize = size_of::<MetaHeader>();
pub const DAMAGE: usize = size_of::<sys::spa_meta_region>();

/// The bytes before the pixels of a cursor.
const CURSOR: usize = size_of::<sys::spa_meta_cursor>() + size_of::<sys::spa_meta_bitmap>();

/// The largest width and height of a cursor, which is enough for a scale of 4.
const LARGEST_CURSOR: usize = 256;

/// The bytes of the metadata with the largest cursor.
pub const LARGEST: usize = CURSOR + LARGEST_CURSOR * LARGEST_CURSOR * PIXEL as usize;

/// The bytes for a cursor that an app has to accept at least.
pub const SMALLEST: usize = CURSOR + PIXEL as usize;

/// A buffer that belongs to a stream. It is valid between the two events for its start and its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Raw(pub NonNull<pw_buffer>);

/// The content of the next buffer.
#[derive(Debug)]
pub struct Content<'a> {
    pub size: Size,
    /// The part that has changed since the last picture, or nothing if only the cursor has.
    pub picture: Option<Part>,
    pub pointer: Option<&'a Pointer>,
    /// The time in nanoseconds.
    pub time: i64,
    pub number: u64,
}

impl Raw {
    /// Sets the memory of the buffer. The result is false if the app does not accept a file.
    ///
    /// # Safety
    ///
    /// The stream has to be about to add this buffer.
    pub unsafe fn share(self, file: &File, (width, height): Size) -> bool {
        // SAFETY: A buffer of a stream with one block has one valid item with its chunk.
        unsafe {
            let buffer = self.0.as_ref().buffer;
            if buffer.is_null() || (*buffer).n_datas == 0 {
                return false;
            }
            let data = &mut *(*buffer).datas;
            if data.type_ & (1 << sys::SPA_DATA_MemFd) == 0 {
                return false;
            }
            data.type_ = sys::SPA_DATA_MemFd;
            data.flags = sys::SPA_DATA_FLAG_READWRITE;
            data.fd = file.as_raw_fd().into();
            data.mapoffset = 0;
            data.maxsize = (width * PIXEL * height).unsigned_abs();
            data.data = std::ptr::null_mut();
        }
        true
    }

    /// Writes everything except the pixels.
    ///
    /// # Safety
    ///
    /// The stream still has to have this buffer, and the app must not read it at this time.
    pub unsafe fn describe(self, content: &Content<'_>) {
        let (width, height) = content.size;
        // SAFETY: The buffer belongs to the stream, and PipeWire checks the size of each item of the metadata.
        unsafe {
            let buffer = self.0.as_ref().buffer;
            let chunk = &mut *(*(*buffer).datas).chunk;
            chunk.offset = 0;
            chunk.stride = width * PIXEL;
            let picture = (width * PIXEL * height).unsigned_abs();
            chunk.size = if content.picture.is_some() { picture } else { 0 };
            // With this mark, an app uses only the cursor.
            let marked = content.picture.is_none();
            chunk.flags = if marked { sys::SPA_CHUNK_FLAG_CORRUPTED.cast_signed() } else { 0 };

            if let Some(header) = find::<sys::spa_meta_header>(buffer, sys::SPA_META_Header) {
                *header = sys::spa_meta_header {
                    flags: 0,
                    offset: 0,
                    pts: content.time,
                    dts_offset: 0,
                    seq: content.number,
                };
            }
            if let Some(region) = find::<sys::spa_meta_region>(buffer, sys::SPA_META_VideoDamage) {
                let part = content.picture.unwrap_or(Part::whole((0, 0)));
                region.region = sys::spa_region {
                    position: sys::spa_point { x: part.x, y: part.y },
                    size: rectangle((part.width, part.height)),
                };
            }
            if let Some(pointer) = content.pointer {
                write_cursor(buffer, pointer);
            }
        }
    }
}

/// Finds an item of the metadata.
///
/// # Safety
///
/// The buffer has to be valid, and `T` has to be the type of the item.
unsafe fn find<'a, T>(buffer: *mut sys::spa_buffer, kind: u32) -> Option<&'a mut T> {
    // SAFETY: The result is null if the buffer lacks an item with this size.
    unsafe { sys::spa_buffer_find_meta_data(buffer, kind, size_of::<T>()).cast::<T>().as_mut() }
}

const fn rectangle((width, height): Size) -> sys::spa_rectangle {
    sys::spa_rectangle { width: width.unsigned_abs(), height: height.unsigned_abs() }
}

/// Writes the place and the image of the cursor. Each buffer has the image, because an app can skip a buffer.
///
/// # Safety
///
/// The buffer has to be valid.
#[expect(clippy::cast_possible_truncation, reason = "The two parts have a few bytes")]
unsafe fn write_cursor(buffer: *mut sys::spa_buffer, pointer: &Pointer) {
    // SAFETY: The image is written only if the item has enough bytes after its two parts.
    unsafe {
        let Some(item) = sys::spa_buffer_find_meta(buffer, sys::SPA_META_Cursor).as_ref() else {
            return;
        };
        let room = (item.size as usize).checked_sub(CURSOR);
        let (Some(room), Some(cursor)) = (room, item.data.cast::<sys::spa_meta_cursor>().as_mut())
        else {
            return;
        };
        let fits = |image: &&Image| image.pixels.len() <= room;
        let image = pointer.image.as_ref().filter(fits).filter(|_| pointer.place.is_some());
        let size = image.map_or((0, 0), |image| image.size);
        // Some apps know no empty image. For them, the cursor is outside the picture.
        let (x, y) = pointer.place.unwrap_or((-1000, -1000));
        *cursor = sys::spa_meta_cursor {
            id: 1,
            flags: 0,
            position: sys::spa_point { x, y },
            hotspot: sys::spa_point { x: pointer.hotspot.0, y: pointer.hotspot.1 },
            bitmap_offset: size_of::<sys::spa_meta_cursor>() as u32,
        };
        let bitmap = std::ptr::from_mut(cursor).add(1).cast::<sys::spa_meta_bitmap>();
        *bitmap = sys::spa_meta_bitmap {
            format: sys::SPA_VIDEO_FORMAT_BGRA,
            size: rectangle(size),
            stride: size.0 * PIXEL,
            offset: if image.is_some() { size_of::<sys::spa_meta_bitmap>() as u32 } else { 0 },
        };
        if let Some(image) = image {
            let pixels = bitmap.add(1).cast::<u8>();
            pixels.copy_from_nonoverlapping(image.pixels.as_ptr(), image.pixels.len());
        }
    }
}
