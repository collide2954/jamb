//! The colors and sizes that the components of Jamb share.
//!
//! The grays and the accent are those of libadwaita 1.10.

use jamb_control::Scheme;

/// A color with red, green, blue and opacity between 0 and 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub opacity: f32,
}

impl Color {
    const fn new(hex: u32) -> Self {
        #[expect(clippy::cast_precision_loss, reason = "A byte fits into an f32")]
        const fn part(hex: u32, shift: u32) -> f32 {
            ((hex >> shift) & 0xff) as f32 / 255.0
        }
        Self { red: part(hex, 16), green: part(hex, 8), blue: part(hex, 0), opacity: 1.0 }
    }

    #[must_use]
    pub const fn with_opacity(self, opacity: f32) -> Self {
        Self { opacity, ..self }
    }

    /// Draws this color over an opaque one.
    #[must_use]
    pub const fn over(self, below: Self) -> Self {
        const fn mix(above: f32, below: f32, opacity: f32) -> f32 {
            above * opacity + below * (1.0 - opacity)
        }
        Self {
            red: mix(self.red, below.red, self.opacity),
            green: mix(self.green, below.green, self.opacity),
            blue: mix(self.blue, below.blue, self.opacity),
            opacity: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    /// The area behind the windows, until the user selects a picture.
    pub desktop: Color,
    /// The surface of the bar and of the lists.
    pub surface: Color,
    pub text: Color,
    /// Text of less importance, such as the name of a hidden window.
    pub dim_text: Color,
    /// The line between two surfaces and around an inactive window.
    pub line: Color,
    /// The background of an item below the pointer.
    pub hovered: Color,
    /// The background of the present item, such as the shown workspace.
    pub selected: Color,
    /// The line around the active window, the selection and links.
    pub accent: Color,
}

pub const fn colors(scheme: Scheme) -> Colors {
    let (desktop, surface, ink) = match scheme {
        Scheme::Light => (0x00d3_d3d6, 0x00eb_ebed, 0x0000_0006),
        Scheme::Dark => (0x0017_1719, 0x002e_2e32, 0x00ff_ffff),
    };
    let text_opacity = match scheme {
        Scheme::Light => 0.8,
        Scheme::Dark => 1.0,
    };
    let (surface, ink) = (Color::new(surface), Color::new(ink));
    Colors {
        desktop: Color::new(desktop),
        surface,
        text: ink.with_opacity(text_opacity).over(surface),
        dim_text: ink.with_opacity(0.6).over(surface),
        line: ink.with_opacity(0.2).over(surface),
        hovered: ink.with_opacity(0.05).over(surface),
        selected: ink.with_opacity(0.12).over(surface),
        accent: Color::new(0x0035_84e4),
    }
}

/// The font of the interface.
pub const FONT: &str = "Adwaita Sans";

/// The size of the text in logical pixels.
pub const TEXT_SIZE: f32 = 13.0;

/// The radius of the corners in logical pixels.
pub const RADIUS: f32 = 4.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// The contrast of two opaque colors by the rules of WCAG 2.
    fn contrast(one: Color, other: Color) -> f32 {
        let linear = |part: f32| {
            if part <= 0.040_45 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
        };
        let light = |color: Color| {
            0.2126 * linear(color.red) + 0.7152 * linear(color.green) + 0.0722 * linear(color.blue)
        };
        let (one, other) = (light(one), light(other));
        (one.max(other) + 0.05) / (one.min(other) + 0.05)
    }

    #[test]
    fn all_text_is_readable() {
        for scheme in [Scheme::Light, Scheme::Dark] {
            let colors = colors(scheme);
            for below in [colors.surface, colors.hovered, colors.selected] {
                assert!(contrast(colors.text, below) >= 7.0, "{scheme:?}");
                assert!(contrast(colors.dim_text, below) >= 3.9, "{scheme:?}");
            }
            assert!(contrast(colors.dim_text, colors.surface) >= 4.5, "{scheme:?}");
        }
    }

    #[test]
    fn a_window_is_clear_against_the_desktop() {
        for scheme in [Scheme::Light, Scheme::Dark] {
            let colors = colors(scheme);
            assert!(contrast(colors.accent, colors.desktop) >= 2.4, "{scheme:?}");
            assert!(contrast(colors.line, colors.desktop) >= 1.1, "{scheme:?}");
        }
    }

    #[test]
    fn a_transparent_color_shows_the_one_below() {
        let (white, black) = (Color::new(0x00ff_ffff), Color::new(0));
        assert_eq!(white.with_opacity(0.0).over(black), black);
        assert_eq!(white.with_opacity(1.0).over(black), white);
        assert!((white.with_opacity(0.25).over(black).green - 0.25).abs() < 1e-6);
    }
}
