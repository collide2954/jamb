//! Halves, thirds and quarters of the screen.

use serde::{Deserialize, Serialize};

use crate::{GAP, LINE, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// The edge of the screen at which a placed window stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Width {
    Half,
    Third,
    TwoThirds,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Row {
    Full,
    Top,
    Bottom,
}

/// The part of the screen that a placed window fills.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Place {
    Maximized,
    Part { side: Side, width: Width, row: Row },
}

impl Place {
    /// Returns the place after Super and an arrow key, or `None` for a floating window.
    pub fn after(current: Option<Self>, direction: Direction) -> Option<Self> {
        use Direction::{Down, Left, Right, Up};
        let side = match direction {
            Left => Side::Left,
            Right => Side::Right,
            Up => return Some(Self::up(current)),
            Down => return Self::down(current),
        };
        Some(match current {
            Some(Self::Part { side: now, width, row }) if now == side => {
                let width = match width {
                    Width::Half => Width::Third,
                    Width::Third => Width::TwoThirds,
                    Width::TwoThirds => Width::Half,
                };
                Self::Part { side, width, row }
            }
            Some(Self::Part { row, .. }) => Self::Part { side, width: Width::Half, row },
            Some(Self::Maximized) | None => Self::Part { side, width: Width::Half, row: Row::Full },
        })
    }

    fn up(current: Option<Self>) -> Self {
        match current {
            Some(Self::Part { side, width, row: Row::Full }) => {
                Self::Part { side, width, row: Row::Top }
            }
            Some(Self::Part { side, width, row: Row::Bottom }) => {
                Self::Part { side, width, row: Row::Full }
            }
            Some(Self::Part { row: Row::Top, .. } | Self::Maximized) | None => Self::Maximized,
        }
    }

    fn down(current: Option<Self>) -> Option<Self> {
        match current {
            Some(Self::Part { side, width, row: Row::Top }) => {
                Some(Self::Part { side, width, row: Row::Full })
            }
            Some(Self::Part { side, width, .. }) => {
                Some(Self::Part { side, width, row: Row::Bottom })
            }
            Some(Self::Maximized) | None => None,
        }
    }

    /// Returns the rectangle of the place in `area`. Each side keeps the gap, also when the window is maximized.
    pub fn rect(self, area: Rect) -> Rect {
        self.framed(area).inset(LINE)
    }

    /// The rectangle with the line of the window.
    fn framed(self, area: Rect) -> Rect {
        let Self::Part { side, width, row } = self else {
            return area.inset(GAP);
        };
        let third = (area.w - 4 * GAP) / 3;
        let w = match width {
            Width::Half => (area.w - 3 * GAP) / 2,
            Width::Third => third,
            Width::TwoThirds => area.w - 3 * GAP - third,
        };
        let x = match side {
            Side::Left => area.x + GAP,
            Side::Right => area.right() - GAP - w,
        };
        let half = (area.h - 3 * GAP) / 2;
        let (y, h) = match row {
            Row::Full => (area.y + GAP, area.h - 2 * GAP),
            Row::Top => (area.y + GAP, half),
            Row::Bottom => (area.bottom() - GAP - half, half),
        };
        Rect::new(x, y, w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 26, 1920, 1054);

    fn press(keys: &[Direction]) -> Option<Place> {
        keys.iter().fold(None, |place, key| Place::after(place, *key))
    }

    #[test]
    fn a_repeated_key_changes_the_width() {
        use Direction::Left;
        let widths: Vec<i32> =
            (1..=4).map(|count| press(&vec![Left; count]).unwrap().rect(AREA).w).collect();
        assert_eq!(widths, [946, 627, 1265, 946]);
    }

    #[test]
    fn up_and_down_reach_the_quarters() {
        use Direction::{Down, Right, Up};
        assert_eq!(press(&[Right, Up]).unwrap().rect(AREA), Rect::new(965, 35, 946, 513));
        assert_eq!(press(&[Right, Down]).unwrap().rect(AREA), Rect::new(965, 558, 946, 513));
        assert_eq!(press(&[Right, Down, Up]), press(&[Right]));
        assert_eq!(press(&[Right, Up, Down]), press(&[Right]));
    }

    #[test]
    fn up_maximizes_and_down_restores() {
        use Direction::{Down, Up};
        assert_eq!(press(&[Up]).unwrap().rect(AREA), Rect::new(9, 35, 1902, 1036));
        assert_eq!(press(&[Up, Down]), None);
        assert_eq!(press(&[Down]), None);
    }

    #[test]
    fn the_other_side_starts_with_a_half() {
        use Direction::{Left, Right, Up};
        assert_eq!(press(&[Left, Left, Up, Right]), press(&[Right, Up]));
    }

    #[test]
    fn placed_windows_fill_the_screen_with_one_gap() {
        for w in 1000..1100 {
            let area = Rect::new(0, 26, w, 1054);
            let part = |side, width| Place::Part { side, width, row: Row::Full }.rect(area);
            let halves = [part(Side::Left, Width::Half), part(Side::Right, Width::Half)];
            let thirds = [part(Side::Left, Width::Third), part(Side::Right, Width::TwoThirds)];
            for [left, right] in [halves, thirds] {
                let gap = right.x - left.right() - 2 * LINE;
                assert!((GAP..=GAP + 1).contains(&gap), "{gap} pixels at a width of {w}");
                assert_eq!((left.x, right.right()), (GAP + LINE, w - GAP - LINE));
            }
        }
    }
}
