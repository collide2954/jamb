//! The rows with gray shapes until a service answers. A panel remembers the kinds of its last rows, so that nothing moves when
//! the real ones arrive.

use std::path::PathBuf;
use std::{env, fs, io};

use jamb_control::Panel;
use jamb_widgets::Skeleton;

use crate::row::{Row, Shape};

/// The highest number of rows, which is more than a panel can show.
const MOST: usize = 32;

/// Returns the kinds of the rows with one letter for each row. They contain no names.
pub fn kinds(rows: &[Row]) -> String {
    let kind = |row: &Row| match row.shape {
        Shape::Line => '-',
        Shape::Heading(_)
        | Shape::Nothing(_)
        | Shape::Choice { .. }
        | Shape::Action { .. }
        | Shape::Skeleton(Skeleton::Name) => 'n',
        Shape::Fact { .. }
        | Shape::Place { .. }
        | Shape::Field
        | Shape::Skeleton(Skeleton::Place) => 'p',
        Shape::Level { .. } | Shape::Skeleton(Skeleton::Level) => 'l',
        Shape::Switch { .. } | Shape::Skeleton(Skeleton::Switch) => 's',
    };
    rows.iter().take(MOST).map(kind).collect()
}

/// Returns the rows for these kinds.
pub fn rows(kinds: &str) -> Vec<Row> {
    let shape = |kind| match kind {
        '-' => Shape::Line,
        'p' => Shape::Skeleton(Skeleton::Place),
        'l' => Shape::Skeleton(Skeleton::Level),
        's' => Shape::Skeleton(Skeleton::Switch),
        _ => Shape::Skeleton(Skeleton::Name),
    };
    kinds.chars().take(MOST).map(|kind| shape(kind).alone()).collect()
}

/// Returns the kinds for the first time, or for a file that has other content.
const fn usual(panel: Panel) -> &'static str {
    match panel {
        Panel::Clock => "",
        Panel::Network => "p-spppp",
        Panel::Bluetooth => "spp-n",
        Panel::Sound => "l-l",
        // The power modes. The other rows of the panel need no service.
        Panel::Power => "nnn",
    }
}

fn path(panel: Panel) -> Option<PathBuf> {
    let cache = env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    let cache = cache.or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".cache")))?;
    Some(cache.join("jamb").join(format!("panel-{}", panel.name())))
}

/// Returns the kinds of the rows that this panel had last.
pub fn read(panel: Panel) -> String {
    let text = path(panel).and_then(|path| fs::read_to_string(path).ok());
    let text = text.filter(|text| text.chars().all(|kind| "-npls".contains(kind)));
    text.unwrap_or_else(|| usual(panel).into())
}

pub fn write(panel: Panel, kinds: &str) -> io::Result<()> {
    let Some(path) = path(panel) else {
        return Ok(());
    };
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(path, kinds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::row::height;

    #[test]
    fn the_shapes_have_the_places_of_the_rows() {
        for panel in Panel::ALL {
            let shapes = rows(usual(panel));
            assert_eq!(kinds(&shapes), usual(panel));
        }
        let real = vec![
            Shape::Switch { name: "Wi-Fi", detail: String::new(), on: true }.alone(),
            Shape::Line.alone(),
            Shape::Nothing("No networks").alone(),
        ];
        let shapes = rows(&kinds(&real));
        assert_eq!(kinds(&shapes), "s-n");
        assert!((height(&shapes) - height(&real)).abs() < 0.01);
    }

    #[test]
    fn a_long_list_has_enough_shapes_for_the_panel() {
        let real = vec![Shape::Heading("").alone(); 200];
        assert!((height(&rows(&kinds(&real))) - height(&real)).abs() < 0.01);
    }
}
