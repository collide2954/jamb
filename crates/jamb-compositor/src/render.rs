//! The picture of an output.

use anyhow::Result;
use jamb_desk::Desk;
use jamb_look::{Color, Colors, colors};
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
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale};
use smithay::wayland::compositor::with_states;

use crate::cursor::Cursors;
use crate::state::Jamb;

render_elements! {
    pub Element<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Window=CropRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
    Picture=MemoryRenderBufferRenderElement<GlesRenderer>,
    Line=SolidColorRenderElement,
}

/// The line of one pixel around a window.
#[derive(Debug)]
pub struct Line {
    sides: [Id; 4],
    color: Color32F,
    commit: CommitCounter,
}

impl Default for Line {
    fn default() -> Self {
        let sides = [Id::new(), Id::new(), Id::new(), Id::new()];
        Self { sides, color: Color32F::TRANSPARENT, commit: CommitCounter::default() }
    }
}

impl Line {
    fn elements(
        &mut self,
        around: Rectangle<i32, Physical>,
        color: Color32F,
    ) -> impl Iterator<Item = Element> {
        if self.color != color {
            self.color = color;
            self.commit.increment();
        }
        let (x, y) = (around.loc.x, around.loc.y);
        let (w, h) = (around.size.w, around.size.h);
        let sides = [
            Rectangle::new((x - 1, y - 1).into(), (w + 2, 1).into()),
            Rectangle::new((x - 1, y + h).into(), (w + 2, 1).into()),
            Rectangle::new((x - 1, y).into(), (1, h).into()),
            Rectangle::new((x + w, y).into(), (1, h).into()),
        ];
        let commit = self.commit;
        self.sides.clone().into_iter().zip(sides).map(move |(id, side)| {
            SolidColorRenderElement::new(id, side, commit, color, Kind::Unspecified).into()
        })
    }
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
) -> Vec<Element> {
    let Some(toplevel) = window.toplevel() else {
        return Vec::new();
    };
    let offset = window.geometry().loc.to_f64().to_physical(scale).to_i32_round();
    let (surface, at) = (toplevel.wl_surface(), frame.loc - offset);
    let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        render_elements_from_surface_tree(renderer, surface, at, scale, 1.0, Kind::Unspecified);
    surfaces
        .into_iter()
        .filter_map(|surface| CropRenderElement::from_element(surface, scale, frame))
        .map(Element::from)
        .collect()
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
        let Self {
            backend, space, desk, windows, cards, overlay, cursor, cursors, drag_icon, ..
        } = self;

        let mut elements = |renderer: &mut GlesRenderer| {
            let mut elements = Vec::new();
            if area.to_f64().contains(at) {
                let at = at - area.loc.to_f64();
                let pointer =
                    Pointer { at, cursor, cursors: &mut *cursors, drag_icon: drag_icon.as_ref() };
                elements.extend(pointer.elements(renderer, scale));
            }
            for window in space.elements_for_output(output).rev() {
                let Some(location) = space.element_location(window) else {
                    continue;
                };
                let at = (location - area.loc).to_f64().to_physical(scale).to_i32_round::<i32>();
                let size = window.geometry().size.to_f64().to_physical(scale).to_i32_round();
                let frame = Rectangle::new(at, size);
                elements.extend(menus(window, renderer, at, scale));
                let opened = windows.iter_mut().find(|(_, opened)| opened.window == *window);
                if let Some((id, opened)) = opened {
                    let color = line_color(desk, *id, &colors);
                    elements.extend(opened.line.elements(frame, paint(color)));
                }
                let card = cards.iter_mut().find(|card| card.window == *window);
                let above = overlay.as_mut().filter(|overlay| overlay.window() == Some(window));
                let lines = card.map(|card| &mut card.line).into_iter();
                for line in lines.chain(above.map(|overlay| &mut overlay.line)) {
                    elements.extend(line.elements(frame, paint(colors.line)));
                }
                elements.extend(content(window, renderer, frame, scale));
            }
            elements
        };
        backend.draw(output, &mut elements, paint(colors.desktop))
    }

    pub fn send_frame_callbacks(&self, output: &Output) {
        let time = self.clock.now();
        let shown = |_: &WlSurface, _: &_| Some(output.clone());
        for window in self.space.elements_for_output(output) {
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

fn paint(color: Color) -> Color32F {
    Color32F::new(color.red, color.green, color.blue, color.opacity)
}
