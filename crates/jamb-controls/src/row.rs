//! The rows of a panel, without their look.

use std::iter;

use jamb_control::Level;
use jamb_look::{ROW_HEIGHT, SPACE_INSIDE};
use jamb_status::power::Mode;
use jamb_widgets::{Icon, LINE};

/// The highest visible part of the rows.
const LONGEST: f32 = 480.0;

/// What a row changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The volume of a device or of an app.
    Volume(u32),
    /// The device for each new sound.
    Device(u32),
    Brightness,
    Mode(Mode),
    Dark,
    Awake,
    Lock,
    Suspend,
    End(End),
    /// The login page of a network.
    Page,
    /// The switch for the Wi-Fi radio.
    Wifi,
    /// A Wi-Fi network by its number.
    Point(u64),
    Cable(u64),
    Tunnel(u64),
    /// The switch for the Bluetooth radio.
    Bluetooth,
    /// A Bluetooth device by its number.
    Peer(u64),
    /// The search for new Bluetooth devices.
    Search,
}

/// An action that closes all apps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    LogOut,
    Restart,
    PowerOff,
}

#[derive(Clone, Debug)]
pub struct Row {
    /// A row without one only shows something.
    pub target: Option<Target>,
    pub shape: Shape,
}

#[derive(Clone, Debug)]
pub enum Shape {
    /// A line between two groups.
    Line,
    Heading(&'static str),
    /// Gray words in the place of an empty list.
    Nothing(&'static str),
    Fact {
        icon: Icon,
        name: String,
        detail: String,
    },
    Level {
        name: Option<String>,
        level: Level,
    },
    /// One of several possibilities.
    Choice {
        name: String,
        detail: &'static str,
        chosen: bool,
    },
    Switch {
        name: &'static str,
        keys: String,
        on: bool,
    },
    Action {
        name: &'static str,
        keys: String,
    },
    /// A connection that a click starts or ends.
    Place {
        icon: Icon,
        name: String,
        detail: String,
        chosen: bool,
        /// It needs a password that is not saved.
        locked: bool,
    },
    /// The field for a password.
    Field,
    /// The reason why a password did not work, below the field.
    Problem(String),
}

impl Shape {
    /// Makes a row that only shows something.
    pub const fn alone(self) -> Row {
        Row { target: None, shape: self }
    }

    pub const fn with(self, target: Target) -> Row {
        Row { target: Some(target), shape: self }
    }
}

impl Row {
    /// Inserts a line between groups, and leaves the empty ones out.
    pub fn groups(groups: impl IntoIterator<Item = Vec<Self>>) -> Vec<Self> {
        let mut rows = Vec::new();
        for group in groups.into_iter().filter(|group| !group.is_empty()) {
            if !rows.is_empty() {
                rows.push(Shape::Line.alone());
            }
            rows.extend(group);
        }
        rows
    }

    pub const fn height(&self) -> f32 {
        match self.shape {
            Shape::Line => LINE + 2.0 * SPACE_INSIDE,
            Shape::Field => ROW_HEIGHT + 2.0 * SPACE_INSIDE,
            _ => ROW_HEIGHT,
        }
    }
}

/// Returns the position of a row below the top of the first one.
fn top(rows: &[Row], index: usize) -> f32 {
    rows.iter().take(index).map(Row::height).sum()
}

/// Returns the height of the visible part.
pub fn height(rows: &[Row]) -> f32 {
    top(rows, rows.len()).clamp(ROW_HEIGHT, LONGEST)
}

/// Whether the list has more rows than the panel can show.
pub fn scrolls(rows: &[Row]) -> bool {
    top(rows, rows.len()) > LONGEST
}

/// Returns the offset at which a row is completely visible, as near as possible to the present one.
pub fn reveal(rows: &[Row], target: Target, offset: f32) -> f32 {
    let Some(index) = rows.iter().position(|row| row.target == Some(target)) else {
        return offset;
    };
    let first = rows.iter().position(|row| row.target.is_some());
    // The headings above the first row have no other way back to the screen.
    let top = if first == Some(index) { 0.0 } else { top(rows, index) };
    offset.max(self::top(rows, index + 1) - height(rows)).min(top)
}

/// Returns the offset at which the password field, its network and the reason below it are visible.
pub fn reveal_field(rows: &[Row], offset: f32) -> f32 {
    let Some(index) = rows.iter().position(|row| matches!(row.shape, Shape::Field)) else {
        return offset;
    };
    let is_problem = rows.get(index + 1).is_some_and(|row| matches!(row.shape, Shape::Problem(_)));
    let end = top(rows, index + 1 + usize::from(is_problem));
    offset.max(end - height(rows)).min(top(rows, index.saturating_sub(1)))
}

/// Keeps the entries of a list at their places while the panel is open, so that a click does not hit another one. A new entry
/// goes below the one that it would follow in a new list.
pub fn keep_places<T>(old: &[T], new: Vec<T>, id: impl Fn(&T) -> u64) -> Vec<T> {
    let place = |list: &[T], wanted| list.iter().position(|entry| id(entry) == wanted);
    let ids: Vec<u64> = new.iter().map(&id).collect();
    let above = iter::once(None).chain(ids.into_iter().map(Some));
    let (mut kept, new): (Vec<_>, Vec<_>) =
        above.zip(new).partition(|(_, entry)| place(old, id(entry)).is_some());
    kept.sort_by_key(|(_, entry)| place(old, id(entry)));
    let mut list: Vec<T> = kept.into_iter().map(|(_, entry)| entry).collect();
    for (above, entry) in new {
        let index = above.and_then(|id| place(&list, id)).map_or(0, |index| index + 1);
        list.insert(index, entry);
    }
    list
}

/// Returns the target of the next row that has one. The selection stops at both ends.
pub fn step(rows: &[Row], present: Option<Target>, by: isize) -> Option<Target> {
    let targets: Vec<Target> = rows.iter().filter_map(|row| row.target).collect();
    let last = targets.len().checked_sub(1)?;
    let index = present.and_then(|present| targets.iter().position(|other| *other == present));
    let next = match index {
        Some(index) => index.saturating_add_signed(by).min(last),
        None if by < 0 => last,
        None => 0,
    };
    targets.get(next).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entries_keep_their_places() {
        for (old, new, expected) in [
            ("", "abc", "abc"),
            ("abc", "cab", "abc"),
            ("abc", "cb", "bc"),
            ("abc", "xcab", "xabc"),
            ("abc", "caxyb", "axybc"),
        ] {
            let list = |names: &str| names.chars().collect::<Vec<char>>();
            let kept = keep_places(&list(old), list(new), |name| u64::from(*name));
            assert_eq!(kept, list(expected), "{old} {new}");
        }
    }

    fn rows() -> Vec<Row> {
        let action = || Shape::Action { name: "", keys: String::new() };
        let mut rows = vec![Shape::Heading("Output").alone()];
        rows.extend((0..30).map(|id| action().with(Target::Device(id))));
        rows.insert(3, Shape::Line.alone());
        rows
    }

    #[test]
    fn the_selection_skips_rows_without_a_target() {
        let rows = rows();
        let device = |id| Some(Target::Device(id));
        assert_eq!(step(&rows, None, 1), device(0));
        assert_eq!(step(&rows, None, -1), device(29));
        assert_eq!(step(&rows, device(1), 1), device(2));
        assert_eq!(step(&rows, device(2), -1), device(1));
        assert_eq!(step(&rows, device(29), 1), device(29));
        assert_eq!(step(&rows, device(0), -1), device(0));
        // The selected device is disconnected.
        assert_eq!(step(&rows, device(99), 1), device(0));
        assert_eq!(step(&[], device(0), 1), None);
    }

    #[test]
    fn a_selected_row_is_on_the_screen() {
        let rows = rows();
        let near = |one: f32, other: f32| assert!((one - other).abs() < 0.01, "{one} {other}");
        near(height(&rows), LONGEST);
        near(height(&[]), ROW_HEIGHT);
        let whole = 31.0 * ROW_HEIGHT + LINE + 2.0 * SPACE_INSIDE;
        near(reveal(&rows, Target::Device(29), 0.0), whole - LONGEST);
        near(reveal(&rows, Target::Device(5), 0.0), 0.0);
        near(reveal(&rows, Target::Device(1), 100.0), 2.0 * ROW_HEIGHT);
        near(reveal(&rows, Target::Device(0), 100.0), 0.0);
        near(reveal(&rows, Target::Lock, 7.0), 7.0);
    }
}
