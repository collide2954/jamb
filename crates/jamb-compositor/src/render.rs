//! The picture of an output.

use std::collections::BTreeMap;

use anyhow::Result;
use jamb_desk::{Desk, WindowId};
use jamb_look::{Color, Colors, SHADOW_WIDTH, WINDOW_RADIUS, colors};
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::render_elements;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::utils::CropRenderElement;
use smithay::backend::renderer::element::{Id, Kind};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::desktop::utils::send_frames_surface_tree;
use smithay::desktop::{PopupManager, Space, Window};
use smithay::input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData};
use smithay::output::Output;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::compositor::with_states;

use crate::backend::Backend;
use crate::background::{self, Background};
use crate::cards::Card;
use crate::cursor::Cursors;
use crate::frame::{EdgeElement, Look, Programs, Rounded};
use crate::lock::Lock;
use crate::overlay::Overlay;
use crate::state::{Jamb, Opened};

render_elements! {
    pub Element<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Window=Rounded<CropRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>,
    Picture=MemoryRenderBufferRenderElement<GlesRenderer>,
    Edge=EdgeElement,
    Background=background::Element,
    Color=SolidColorRenderElement,
    Bar=CropRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
}

struct Pointer<'a> {
    at: Point<f64, Logical>,
    cursor: &'a CursorImageStatus,
    cursors: &'a mut Cursors,
    drag_icon: Option<&'a WlSurface>,
}

impl Pointer<'_> {
    fn elements(self, renderer: &mut GlesRenderer, scale: f64) -> Vec<Element> {
        let physical = |at: Point<f64, Logical>| at.to_physical(Scale::from(scale));
        let mut elements = Vec::new();
        match self.cursor {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Surface(surface) if surface.is_alive() => {
                let at = physical(self.at - surface_hotspot(surface)).to_i32_round::<i32>();
                elements.extend(render_elements_from_surface_tree(
                    renderer,
                    surface,
                    at,
                    scale,
                    1.0,
                    Kind::Cursor,
                ));
            }
            CursorImageStatus::Surface(_) => {
                elements.extend(named(self.cursors, CursorIcon::Default, self.at, renderer, scale));
            }
            CursorImageStatus::Named(icon) => {
                elements.extend(named(self.cursors, *icon, self.at, renderer, scale));
            }
        }
        if let Some(icon) = self.drag_icon.filter(|icon| icon.is_alive()) {
            let at = physical(self.at).to_i32_round::<i32>();
            elements.extend(render_elements_from_surface_tree(
                renderer,
                icon,
                at,
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }
        elements
    }
}

/// Returns the place in the image of the cursor to which it points.
fn hotspot(cursor: &CursorImageStatus, cursors: &mut Cursors, scale: f64) -> Point<f64, Logical> {
    let icon = match cursor {
        CursorImageStatus::Surface(surface) if surface.is_alive() => {
            return surface_hotspot(surface);
        }
        CursorImageStatus::Named(icon) => *icon,
        CursorImageStatus::Surface(_) | CursorImageStatus::Hidden => CursorIcon::Default,
    };
    cursors.picture(icon, whole(scale)).map_or_default(|picture| picture.hotspot.to_f64())
}

fn surface_hotspot(surface: &WlSurface) -> Point<f64, Logical> {
    with_states(surface, |states| {
        let data = states.data_map.get::<CursorImageSurfaceData>();
        data.and_then(|data| data.lock().ok()).map_or_default(|data| data.hotspot.to_f64())
    })
}

/// Returns the whole scale in which a cursor has enough pixels.
#[expect(clippy::cast_possible_truncation, reason = "The scale is at most 4")]
pub fn whole(scale: f64) -> i32 {
    scale.ceil() as i32
}

fn named(
    cursors: &mut Cursors,
    icon: CursorIcon,
    at: Point<f64, Logical>,
    renderer: &mut GlesRenderer,
    scale: f64,
) -> Option<Element> {
    let picture = cursors.picture(icon, whole(scale))?;
    let at = (at - picture.hotspot.to_f64()).to_physical(Scale::from(scale));
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        at,
        &picture.buffer,
        None,
        None,
        None,
        Kind::Cursor,
    )
    .inspect_err(|error| tracing::warn!("Could not draw the cursor: {error}"))
    .ok()
    .map(Into::into)
}

/// The menus of a window, which can extend beyond its frame.
fn menus(
    window: &Window,
    renderer: &mut GlesRenderer,
    at: Point<i32, Physical>,
    scale: f64,
) -> Vec<Element> {
    let Some(toplevel) = window.toplevel() else {
        return Vec::new();
    };
    PopupManager::popups_for_surface(toplevel.wl_surface())
        .flat_map(|(menu, offset)| {
            let offset = (offset - menu.geometry().loc).to_f64().to_physical(scale);
            let at = at + offset.to_i32_round();
            let kind = Kind::Unspecified;
            render_elements_from_surface_tree(renderer, menu.wl_surface(), at, scale, 1.0, kind)
        })
        .collect()
}

/// The surfaces of a window inside its frame. Many apps draw a shadow of their own outside it.
fn content(
    window: &Window,
    renderer: &mut GlesRenderer,
    frame: Rectangle<i32, Physical>,
    scale: f64,
    opacity: f32,
) -> impl Iterator<Item = CropRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>> {
    let surfaces = window.toplevel().map(|toplevel| {
        let offset = window.geometry().loc.to_f64().to_physical(scale).to_i32_round();
        let (surface, at) = (toplevel.wl_surface(), frame.loc - offset);
        render_elements_from_surface_tree(renderer, surface, at, scale, opacity, Kind::Unspecified)
    });
    let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = surfaces.unwrap_or_default();
    surfaces
        .into_iter()
        .filter_map(move |surface| CropRenderElement::from_element(surface, scale, frame))
}

/// The opacity of the dark layer below a dialog that waits for an answer.
const DIMNESS: f32 = 0.4;

/// Covers an output with a color.
fn area_of_color(id: &Id, size: Size<i32, Physical>, color: Color32F, opacity: f32) -> Element {
    // The next frame can have another opacity, and the renderer has to notice it.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "The opacity is between 0 and 1"
    )]
    let commit = CommitCounter::from((opacity * 10_000.0) as usize);
    let (whole, color) = (Rectangle::from_size(size), color * opacity);
    SolidColorRenderElement::new(id.clone(), whole, commit, color, Kind::Unspecified).into()
}

/// The parts of the state that a picture of an output shows.
pub struct Scene<'a> {
    output: Output,
    area: Rectangle<i32, Logical>,
    target: Size<i32, Physical>,
    scale: f64,
    colors: Colors,
    /// The place of the pointer in the space of all outputs, or nothing if the picture leaves it out.
    pub pointer: Option<Point<f64, Logical>>,
    /// The opacity of the dark layer over a dimmed screen.
    pub darkness: f32,
    /// How much of the lock screen is visible, from 0 to 1.
    level: f32,
    lock_window: Option<Window>,
    lock: Option<&'a Lock>,
    programs: &'a Programs,
    space: &'a Space<Window>,
    desk: &'a Desk,
    windows: &'a mut BTreeMap<WindowId, Opened>,
    cards: &'a mut [Card],
    overlay: Option<&'a mut Overlay>,
    cursor: &'a CursorImageStatus,
    cursors: &'a mut Cursors,
    drag_icon: Option<&'a WlSurface>,
    cover: &'a Id,
    shade: &'a Id,
    dimness: &'a Id,
    background: &'a Background,
}

impl Scene<'_> {
    /// The color behind the windows.
    pub fn clear(&self) -> Color32F {
        paint(self.colors.desktop)
    }

    /// Returns the elements of the picture from the highest to the lowest one.
    pub fn elements(&mut self, renderer: &mut GlesRenderer) -> Vec<Element> {
        let (area, target, scale, level) = (self.area, self.target, self.scale, self.level);
        let colors = self.colors;
        let mut elements = Vec::new();
        if self.darkness > 0.0 {
            elements.push(area_of_color(self.shade, target, Color32F::BLACK, self.darkness));
        }
        if let Some(at) = self.pointer.filter(|at| area.to_f64().contains(*at)) {
            let at = at - area.loc.to_f64();
            let (cursor, cursors) = (self.cursor, &mut *self.cursors);
            let pointer = Pointer { at, cursor, cursors, drag_icon: self.drag_icon };
            elements.extend(pointer.elements(renderer, scale));
        }
        if level > 0.0 {
            let whole = Rectangle::from_size(target);
            if let Some(window) = &self.lock_window {
                let content = content(window, renderer, whole, scale, level);
                elements.extend(content.map(Element::Bar));
            }
            let blurred = self.background.blurred(&self.output, target, scale, level);
            // Text on the picture is readable only with a color between them.
            let color = if blurred.is_some() { colors.veil } else { colors.desktop };
            elements.push(area_of_color(
                self.cover,
                target,
                paint(color.with_opacity(1.0)),
                level * color.opacity,
            ));
            elements.extend(blurred.map(Element::from));
        }
        // A locked session is not only below the lock screen. It is not drawn at all.
        let visible = level < 1.0;
        let dialog = self.overlay.as_deref().filter(|overlay| overlay.is_modal() && visible);
        let dialog = dialog.and_then(Overlay::window).cloned();
        let mut shade =
            dialog.is_some().then(|| area_of_color(self.dimness, target, Color32F::BLACK, DIMNESS));
        for window in self.space.elements_for_output(&self.output).rev().filter(|_| visible) {
            if self.lock.is_some_and(|lock| lock.has(window)) {
                continue;
            }
            // The dialog is the highest window.
            if dialog.as_ref() != Some(window) {
                elements.extend(shade.take());
            }
            let Some(location) = self.space.element_location(window) else {
                continue;
            };
            let at = (location - area.loc).to_f64().to_physical(scale).to_i32_round::<i32>();
            let size = window.geometry().size.to_f64().to_physical(scale).to_i32_round();
            let frame = Rectangle::new(at, size);
            elements.extend(menus(window, renderer, at, scale));
            let content = content(window, renderer, frame, scale, 1.0);

            let opened = self.windows.iter_mut().find(|(_, opened)| opened.window == *window);
            let card = self.cards.iter_mut().find(|card| card.window == *window);
            let above =
                self.overlay.as_deref_mut().filter(|overlay| overlay.window() == Some(window));
            let edge = opened
                .map(|(id, opened)| (&mut opened.edge, line_color(self.desk, *id, &colors)))
                .or_else(|| card.map(|card| (&mut card.edge, colors.line)))
                .or_else(|| above.map(|overlay| (&mut overlay.edge, colors.line)));
            let Some((edge, line)) = edge else {
                // The bar ends at the edges of the monitor.
                elements.extend(content.map(Element::Bar));
                continue;
            };
            let look = look(line, &colors, scale);
            elements.extend(content.map(|part| {
                Element::Window(Rounded::new(self.programs, part, frame, look.radius, target))
            }));
            elements.push(Element::Edge(edge.element(self.programs, frame, look)));
        }
        elements.extend(shade);
        if visible {
            let picture = self.background.sharp(&self.output, target, scale);
            elements.extend(picture.map(Element::from));
        }
        elements
    }
}

impl Jamb {
    /// Returns the renderer and what it draws on an output.
    pub fn scene(&mut self, output: &Output) -> Option<(&mut Backend, Scene<'_>)> {
        let area = self.space.output_geometry(output)?;
        let at = self.pointer.current_location();
        let hidden = self.lock.as_ref().is_some_and(|lock| lock.hides_pointer(at));
        let scene = Scene {
            output: output.clone(),
            area,
            target: output.current_mode().map_or((1, 1).into(), |mode| mode.size),
            scale: output.current_scale().fractional_scale(),
            colors: colors(self.settings.scheme),
            pointer: (!hidden).then_some(at),
            darkness: self.idle.darkness(),
            level: self.lock_level(),
            lock_window: self.lock_window(output),
            lock: self.lock.as_ref(),
            programs: &self.programs,
            space: &self.space,
            desk: &self.desk,
            windows: &mut self.windows,
            cards: &mut self.cards,
            overlay: self.overlay.as_mut(),
            cursor: &self.cursor,
            cursors: &mut self.cursors,
            drag_icon: self.drag_icon.as_ref(),
            cover: &self.cover,
            shade: &self.shade,
            dimness: &self.dimness,
            background: &self.background,
        };
        Some((&mut self.backend, scene))
    }

    /// Draws an output. The result is true if the backend reports when the frame is on the screen.
    pub fn render(&mut self, output: &Output) -> Result<bool> {
        let Some((backend, mut scene)) = self.scene(output) else {
            return Ok(false);
        };
        let clear = scene.clear();
        backend.draw(output, &mut |renderer| scene.elements(renderer), clear)
    }

    /// Returns the elements of a window alone, with its upper left corner at the start of the picture. The pointer has
    /// its place in the window.
    pub fn window_elements(
        &mut self,
        id: WindowId,
        size: Size<i32, Physical>,
        pointer: Option<Point<f64, Logical>>,
    ) -> Vec<Element> {
        let scale = self.settings.scale;
        let Some(window) = self.windows.get(&id).map(|opened| &opened.window) else {
            return Vec::new();
        };
        let renderer = self.backend.renderer();
        let mut elements = Vec::new();
        if let Some(at) = pointer {
            let (cursor, cursors) = (&self.cursor, &mut self.cursors);
            let pointer = Pointer { at, cursor, cursors, drag_icon: self.drag_icon.as_ref() };
            elements.extend(pointer.elements(renderer, scale));
        }
        elements.extend(menus(window, renderer, Point::default(), scale));
        let content = content(window, renderer, Rectangle::from_size(size), scale, 1.0);
        elements.extend(content.map(Element::Bar));
        elements
    }

    /// Returns the elements of the cursor alone, with its upper left corner at the start of the picture, and the place
    /// to which it points.
    pub fn cursor_elements(&mut self) -> (Vec<Element>, Point<i32, Physical>) {
        let scale = self.settings.scale;
        let hotspot = hotspot(&self.cursor, &mut self.cursors, scale);
        let (cursor, cursors) = (&self.cursor, &mut self.cursors);
        let pointer = Pointer { at: hotspot, cursor, cursors, drag_icon: None };
        let elements = pointer.elements(self.backend.renderer(), scale);
        (elements, hotspot.to_physical(scale).to_i32_round())
    }

    pub fn send_frame_callbacks(&self, output: &Output) {
        let time = self.clock.now();
        let shown = |_: &WlSurface, _: &_| Some(output.clone());
        let covered = self.lock_level() >= 1.0;
        for window in self.space.elements_for_output(output) {
            // An app without a visible or shared window does not need to draw.
            if covered && !self.lock.as_ref().is_some_and(|lock| lock.has(window)) {
                continue;
            }
            window.send_frame(output, time, None, shown);
        }
        // An app stops to draw a window that is not on a screen, but a shared one has to continue.
        for window in self.captured_windows().filter(|_| !covered) {
            if self.space.element_location(window).is_none() {
                window.send_frame(output, time, None, shown);
            }
        }
        // The first frame of a window comes before its first place on the screen.
        for window in &self.unopened {
            window.send_frame(output, time, None, shown);
        }
        let cursor = match &self.cursor {
            CursorImageStatus::Surface(surface) if surface.is_alive() => Some(surface),
            _ => None,
        };
        for surface in cursor.into_iter().chain(&self.drag_icon) {
            send_frames_surface_tree(surface, output, time, None, shown);
        }
    }
}

fn line_color(desk: &Desk, id: u64, colors: &Colors) -> Color {
    if desk.focused() == Some(id) { colors.accent } else { colors.line }
}

#[expect(clippy::cast_possible_truncation, reason = "The scale is at most 4")]
fn look(line: Color, colors: &Colors, scale: f64) -> Look {
    let scale = scale as f32;
    Look {
        line,
        radius: WINDOW_RADIUS * scale,
        blur: SHADOW_WIDTH * scale,
        shade: colors.shadow_opacity,
    }
}

fn paint(color: Color) -> Color32F {
    Color32F::new(color.red, color.green, color.blue, color.opacity)
}
