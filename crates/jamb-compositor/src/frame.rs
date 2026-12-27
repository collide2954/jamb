//! The frame of a window: its round corners, the line around it and its shadow.

use anyhow::{Context, Result};
use jamb_look::Color;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, Uniform, UniformName,
    UniformType, UniformValue,
};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform};

/// The width of the line in physical pixels.
const LINE: i32 = 1;

/// The parts of the look that depend on the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub line: Color,
    /// The radius of the corners in physical pixels.
    pub radius: f32,
    /// The width of the shadow in physical pixels.
    pub blur: f32,
    /// The opacity of the shadow beside the window.
    pub shade: f32,
}

/// The shaders for the frames of the windows.
#[derive(Clone, Debug)]
pub struct Programs {
    rounded: GlesTexProgram,
    edge: GlesPixelProgram,
}

impl Programs {
    pub fn new(renderer: &mut GlesRenderer) -> Result<Self> {
        let name = UniformName::new;
        let rounded = renderer
            .compile_custom_texture_shader(
                include_str!("shaders/rounded.frag"),
                &[
                    name("to_output", UniformType::Matrix3x3),
                    name("frame", UniformType::_4f),
                    name("radius", UniformType::_1f),
                ],
            )
            .context("Could not compile the shader for round corners")?;
        let edge = renderer
            .compile_custom_pixel_shader(
                include_str!("shaders/edge.frag"),
                &[
                    name("margin", UniformType::_1f),
                    name("radius", UniformType::_1f),
                    name("blur", UniformType::_1f),
                    name("shade", UniformType::_1f),
                    name("line_color", UniformType::_3f),
                ],
            )
            .context("Could not compile the shader for the line and the shadow")?;
        Ok(Self { rounded, edge })
    }
}

/// The line and the shadow of a window. They are below its contents.
#[derive(Debug, Default)]
pub struct Edge {
    drawn: Option<EdgeElement>,
}

impl Edge {
    /// Returns the picture around a window.
    pub fn element(
        &mut self,
        programs: &Programs,
        window: Rectangle<i32, Physical>,
        look: Look,
    ) -> EdgeElement {
        let new = || EdgeElement::new(programs.edge.clone(), window, look);
        let drawn = self.drawn.get_or_insert_with(new);
        // The renderer notices a new place by itself.
        if drawn.window.size != window.size || drawn.look != look {
            drawn.commit.increment();
        }
        drawn.window = window;
        drawn.look = look;
        drawn.clone()
    }
}

#[derive(Clone, Debug)]
pub struct EdgeElement {
    id: Id,
    commit: CommitCounter,
    program: GlesPixelProgram,
    window: Rectangle<i32, Physical>,
    look: Look,
}

impl EdgeElement {
    fn new(program: GlesPixelProgram, window: Rectangle<i32, Physical>, look: Look) -> Self {
        Self { id: Id::new(), commit: CommitCounter::default(), program, window, look }
    }

    /// The space around the window that the line and the shadow need.
    #[expect(clippy::cast_possible_truncation, reason = "The shadow is small")]
    fn margin(&self) -> i32 {
        // The shadow is a quarter of its width lower than the window.
        LINE + (self.look.blur * 1.25).ceil() as i32
    }

    fn size(&self) -> Size<i32, Physical> {
        self.window.size + Size::from((2 * self.margin(), 2 * self.margin()))
    }
}

impl Element for EdgeElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        let size = self.size();
        Rectangle::from_size((f64::from(size.w), f64::from(size.h)).into())
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        let margin = self.margin();
        Rectangle::new(self.window.loc - Point::from((margin, margin)), self.size())
    }
}

impl RenderElement<GlesRenderer> for EdgeElement {
    #[expect(clippy::cast_precision_loss, reason = "The margin is small")]
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let Look { line, radius, blur, shade } = self.look;
        frame.render_pixel_shader_to(
            &self.program,
            src,
            dst,
            (self.size().w, self.size().h).into(),
            Some(damage),
            1.0,
            &[
                Uniform::new("margin", self.margin() as f32),
                Uniform::new("radius", radius),
                Uniform::new("blur", blur),
                Uniform::new("shade", shade),
                Uniform::new("line_color", (line.red, line.green, line.blue)),
            ],
        )
    }
}

/// Cuts the corners of a part of a window.
#[derive(Debug)]
pub struct Rounded<E> {
    element: E,
    program: GlesTexProgram,
    window: Rectangle<i32, Physical>,
    radius: f32,
    /// The size of the picture that the monitor receives, before a rotation.
    target: Size<i32, Physical>,
}

impl<E: Element> Rounded<E> {
    pub fn new(
        programs: &Programs,
        element: E,
        window: Rectangle<i32, Physical>,
        radius: f32,
        target: Size<i32, Physical>,
    ) -> Self {
        Self { element, program: programs.rounded.clone(), window, radius, target }
    }
}

impl<E: Element> Element for Rounded<E> {
    fn id(&self) -> &Id {
        self.element.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.element.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.element.src()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.element.geometry(scale)
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.element.location(scale)
    }

    fn transform(&self) -> Transform {
        self.element.transform()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.element.damage_since(scale, commit)
    }

    /// The corners show what is below the window.
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        let origin = self.element.geometry(scale).loc;
        let corners = corners(self.window, self.radius).map(|mut corner| {
            corner.loc -= origin;
            corner
        });
        let regions = self.element.opaque_regions(scale);
        Rectangle::subtract_rects_many(regions, corners).into_iter().collect()
    }

    fn alpha(&self) -> f32 {
        self.element.alpha()
    }

    fn kind(&self) -> Kind {
        self.element.kind()
    }
}

impl<E: RenderElement<GlesRenderer>> RenderElement<GlesRenderer> for Rounded<E> {
    #[expect(clippy::cast_precision_loss, reason = "A monitor has less than 2^23 pixels in a row")]
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let (loc, size) = (self.window.loc, self.window.size);
        let window = (loc.x as f32, loc.y as f32, size.w as f32, size.h as f32);
        let matrix = to_output(frame.projection(), (self.target.w as f32, self.target.h as f32));
        let to_output = Uniform::new(
            "to_output",
            UniformValue::Matrix3x3 { matrices: vec![matrix], transpose: false },
        );
        let uniforms =
            vec![to_output, Uniform::new("frame", window), Uniform::new("radius", self.radius)];
        frame.override_default_tex_program(self.program.clone(), uniforms);
        let drawn = self.element.draw(frame, src, dst, damage, opaque_regions);
        frame.clear_tex_program_override();
        drawn
    }

    /// A plane of the graphics chip cannot cut the corners.
    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// Returns the squares that contain the curves of the corners.
fn corners(window: Rectangle<i32, Physical>, radius: f32) -> [Rectangle<i32, Physical>; 4] {
    #[expect(clippy::cast_possible_truncation, reason = "The radius is small")]
    let side = radius.ceil() as i32;
    let (left, top) = (window.loc.x, window.loc.y);
    let (right, bottom) = (left + window.size.w - side, top + window.size.h - side);
    [(left, top), (right, top), (left, bottom), (right, bottom)]
        .map(|at| Rectangle::new(at.into(), (side, side).into()))
}

/// Returns the matrix from the pixels of the target to the pixels of the output, which can be rotated.
///
/// The projection has the columns of a matrix from the output to coordinates between -1 and 1.
fn to_output(projection: &[f32; 9], target: (f32, f32)) -> [f32; 9] {
    let [right_x, right_y, _, down_x, down_y, _, start_x, start_y, _] = *projection;
    let area = right_x * down_y - down_x * right_y;
    // A pixel of the target has the coordinate 2 * pixel / size - 1.
    let (across, along) = (2.0 / target.0 / area, 2.0 / target.1 / area);
    let (from_x, from_y) = ((-1.0 - start_x) / area, (-1.0 - start_y) / area);
    [
        down_y * across,
        -right_y * across,
        0.0,
        -down_x * along,
        right_x * along,
        0.0,
        down_y * from_x - down_x * from_y,
        right_x * from_y - right_y * from_x,
        1.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(matrix: &[f32; 9], x: f32, y: f32) -> (f32, f32) {
        let part = |row: usize| matrix[row] * x + matrix[row + 3] * y + matrix[row + 6];
        (part(0), part(1))
    }

    #[test]
    fn a_pixel_of_the_target_finds_its_place_on_the_output() {
        let near = |one: (f32, f32), other: (f32, f32)| {
            assert!((one.0 - other.0).abs() < 0.01 && (one.1 - other.1).abs() < 0.01, "{one:?}");
        };
        // The output has 800 × 600 pixels, with the first row at the top or at the bottom of the target.
        let upright = [2.0 / 800.0, 0.0, 0.0, 0.0, 2.0 / 600.0, 0.0, -1.0, -1.0, 1.0];
        near(apply(&to_output(&upright, (800.0, 600.0)), 100.0, 50.0), (100.0, 50.0));
        let flipped = [2.0 / 800.0, 0.0, 0.0, 0.0, -2.0 / 600.0, 0.0, -1.0, 1.0, 1.0];
        near(apply(&to_output(&flipped, (800.0, 600.0)), 100.0, 50.0), (100.0, 550.0));
        // The output is rotated by a quarter, so its width is the height of the target.
        let rotated = [0.0, 2.0 / 800.0, 0.0, -2.0 / 600.0, 0.0, 0.0, 1.0, -1.0, 1.0];
        near(apply(&to_output(&rotated, (600.0, 800.0)), 590.0, 100.0), (100.0, 10.0));
    }

    #[test]
    fn the_corners_are_inside_the_window() {
        let window = Rectangle::new((10, 20).into(), (100, 50).into());
        let corners = corners(window, 7.5);
        assert!(corners.iter().all(|corner| window.contains_rect(*corner)));
        assert_eq!(corners[3], Rectangle::new((102, 62).into(), (8, 8).into()));
    }
}
