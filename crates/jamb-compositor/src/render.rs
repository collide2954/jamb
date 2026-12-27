//! The picture of an output.

use anyhow::Result;
use jamb_desk::Desk;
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
use smithay::desktop::{PopupManager, Window};
use smithay::input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData};
use smithay::output::Output;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::compositor::with_states;

use crate::background;
use crate::cursor::Cursors;
use crate::frame::{EdgeElement, Look, Rounded};
use crate::state::Jamb;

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
                let hotspot = with_states(surface, |states| {
                    let data = states.data_map.get::<CursorImageSurfaceData>();
                    data.and_then(|data| data.lock().ok())
                        .map_or((0, 0).into(), |data| data.hotspot)
                });
                let at = physical(self.at - hotspot.to_f64()).to_i32_round::<i32>();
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

fn named(
    cursors: &mut Cursors,
    icon: CursorIcon,
    at: Point<f64, Logical>,
    renderer: &mut GlesRenderer,
    scale: f64,
) -> Option<Element> {
    #[expect(clippy::cast_possible_truncation, reason = "The scale is at most 4")]
    let picture = cursors.picture(icon, scale.ceil() as i32)?;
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

impl Jamb {
    /// Draws an output. The result is true if the backend reports when the frame is on the screen.
    pub fn render(&mut self, output: &Output) -> Result<bool> {
        let Some(area) = self.space.output_geometry(output) else {
            return Ok(false);
        };
        let scale = output.current_scale().fractional_scale();
        let colors = colors(self.settings.scheme);
        let at = self.pointer.current_location();
        let level = self.lock_level();
        let darkness = self.idle.darkness();
        let lock_window = self.lock_window(output);
        let Self {
            backend,
            programs,
            space,
            desk,
            windows,
            cards,
            overlay,
            cursor,
            cursors,
            drag_icon,
            cover,
            shade,
            lock,
            background,
            ..
        } = self;
        let target = output.current_mode().map_or((1, 1).into(), |mode| mode.size);

        let mut elements = |renderer: &mut GlesRenderer| {
            let mut elements = Vec::new();
            if darkness > 0.0 {
                elements.push(area_of_color(shade, target, Color32F::BLACK, darkness));
            }
            let hidden = lock.as_ref().is_some_and(|lock| lock.hides_pointer(at));
            if area.to_f64().contains(at) && !hidden {
                let at = at - area.loc.to_f64();
                let pointer =
                    Pointer { at, cursor, cursors: &mut *cursors, drag_icon: drag_icon.as_ref() };
                elements.extend(pointer.elements(renderer, scale));
            }
            if level > 0.0 {
                let whole = Rectangle::from_size(target);
                if let Some(window) = &lock_window {
                    let content = content(window, renderer, whole, scale, level);
                    elements.extend(content.map(Element::Bar));
                }
                let blurred = background.blurred(output, target, scale, level);
                // Text on the picture is readable only with a color between them.
                let color = if blurred.is_some() { colors.veil } else { colors.desktop };
                elements.push(area_of_color(
                    cover,
                    target,
                    paint(color.with_opacity(1.0)),
                    level * color.opacity,
                ));
                elements.extend(blurred.map(Element::from));
            }
            // A locked session is not only below the lock screen. It is not drawn at all.
            let visible = level < 1.0;
            for window in space.elements_for_output(output).rev().filter(|_| visible) {
                if lock.as_ref().is_some_and(|lock| lock.has(window)) {
                    continue;
                }
                let Some(location) = space.element_location(window) else {
                    continue;
                };
                let at = (location - area.loc).to_f64().to_physical(scale).to_i32_round::<i32>();
                let size = window.geometry().size.to_f64().to_physical(scale).to_i32_round();
                let frame = Rectangle::new(at, size);
                elements.extend(menus(window, renderer, at, scale));
                let content = content(window, renderer, frame, scale, 1.0);

                let opened = windows.iter_mut().find(|(_, opened)| opened.window == *window);
                let card = cards.iter_mut().find(|card| card.window == *window);
                let above = overlay.as_mut().filter(|overlay| overlay.window() == Some(window));
                let edge = opened
                    .map(|(id, opened)| (&mut opened.edge, line_color(desk, *id, &colors)))
                    .or_else(|| card.map(|card| (&mut card.edge, colors.line)))
                    .or_else(|| above.map(|overlay| (&mut overlay.edge, colors.line)));
                let Some((edge, line)) = edge else {
                    // The bar ends at the edges of the monitor.
                    elements.extend(content.map(Element::Bar));
                    continue;
                };
                let look = look(line, &colors, scale);
                elements.extend(content.map(|part| {
                    Element::Window(Rounded::new(programs, part, frame, look.radius, target))
                }));
                elements.push(Element::Edge(edge.element(programs, frame, look)));
            }
            if visible {
                elements.extend(background.sharp(output, target, scale).map(Element::from));
            }
            elements
        };
        backend.draw(output, &mut elements, paint(colors.desktop))
    }

    pub fn send_frame_callbacks(&self, output: &Output) {
        let time = self.clock.now();
        let shown = |_: &WlSurface, _: &_| Some(output.clone());
        let covered = self.lock_level() >= 1.0;
        for window in self.space.elements_for_output(output) {
            // An app that nobody sees does not need to draw.
            if covered && !self.lock.as_ref().is_some_and(|lock| lock.has(window)) {
                continue;
            }
            window.send_frame(output, time, None, shown);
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
