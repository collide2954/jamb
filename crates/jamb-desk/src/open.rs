//! The position of a new window.

use crate::{GAP, LINE, Rect};

/// Returns the position of a new window of the size `(w, h)`.
///
/// `windows` are the visible windows, the most recently used one first. The new window goes into the largest free area
/// that can contain it. Without such an area it covers as little as possible, and least of all the recent windows.
pub fn position(area: Rect, (w, h): (i32, i32), windows: &[Rect]) -> (i32, i32) {
    let framed: Vec<Rect> = windows.iter().map(|window| window.inset(-LINE)).collect();
    let (x, y) = framed_position(area, (w + 2 * LINE, h + 2 * LINE), &framed);
    (x + LINE, y + LINE)
}

/// Does the same for rectangles that include the line.
fn framed_position(area: Rect, (w, h): (i32, i32), windows: &[Rect]) -> (i32, i32) {
    let inner = area.inset(GAP);
    let free = free_areas(inner, windows)
        .into_iter()
        .filter(|free| free.w >= w && free.h >= h)
        .max_by_key(|free| (free.area(), -free.y, -free.x));
    if let Some(free) = free {
        return (free.x, free.y);
    }

    let xs = candidates(inner.x, inner.right(), w, windows.iter().map(|r| (r.x, r.right())));
    let ys = candidates(inner.y, inner.bottom(), h, windows.iter().map(|r| (r.y, r.bottom())));
    let mut best = (inner.x, inner.y);
    let mut least = i64::MAX;
    for &y in &ys {
        for &x in &xs {
            let cost = cost(Rect::new(x, y, w, h), windows);
            if cost < least {
                least = cost;
                best = (x, y);
            }
        }
    }
    best
}

/// The covered area, in which the most recent window counts twice as much as the oldest one.
fn cost(new: Rect, windows: &[Rect]) -> i64 {
    let count = i64::try_from(windows.len()).unwrap_or(i64::MAX);
    windows.iter().zip(0..).map(|(window, age)| new.overlap(*window) * (2 * count - age)).sum()
}

/// The positions along one axis where the new window touches an edge of the area or of another window.
fn candidates(
    start: i32,
    end: i32,
    size: i32,
    windows: impl Iterator<Item = (i32, i32)>,
) -> Vec<i32> {
    let last = (end - size).max(start);
    let mut all = vec![start, last];
    for (low, high) in windows {
        all.extend([low, high + GAP, low - GAP - size, high - size]);
    }
    all.retain(|at| (start..=last).contains(at));
    all.sort_unstable();
    all.dedup();
    all
}

/// All free rectangles that cannot grow on any side. Each one keeps the gap to the windows.
fn free_areas(area: Rect, windows: &[Rect]) -> Vec<Rect> {
    let blocked: Vec<Rect> = windows
        .iter()
        .map(|window| window.inset(-GAP))
        .filter(|window| window.overlap(area) > 0)
        .collect();
    let mut edges: Vec<i32> = blocked.iter().flat_map(|r| [r.x, r.right()]).collect();
    edges.extend([area.x, area.right()]);
    edges.retain(|x| (area.x..=area.right()).contains(x));
    edges.sort_unstable();
    edges.dedup();

    let mut free = Vec::new();
    for (index, &left) in edges.iter().enumerate() {
        for &right in &edges[index + 1..] {
            let mut rows: Vec<(i32, i32)> = blocked
                .iter()
                .filter(|r| r.x < right && left < r.right())
                .map(|r| (r.y, r.bottom()))
                .collect();
            rows.sort_unstable();
            let mut top = area.y;
            for (low, high) in rows.into_iter().chain([(area.bottom(), area.bottom())]) {
                if low > top {
                    free.push(Rect::new(left, top, right - left, low.min(area.bottom()) - top));
                }
                top = top.max(high);
            }
        }
    }
    free
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const AREA: Rect = Rect::new(0, 26, 1920, 1054);

    #[test]
    fn the_first_window_opens_at_the_top_left() {
        assert_eq!(position(AREA, (800, 600), &[]), (9, 35));
    }

    #[test]
    fn a_second_window_opens_beside_the_first() {
        assert_eq!(position(AREA, (800, 600), &[Rect::new(9, 35, 800, 600)]), (819, 35));
    }

    #[test]
    fn the_largest_free_area_wins() {
        // 599 pixels are free at the left and 699 at the right.
        let middle = Rect::new(616, 34, 588, 1038);
        assert_eq!(position(AREA, (500, 500), &[middle]), (1214, 35));
    }

    #[test]
    fn a_window_without_space_covers_the_older_window() {
        let recent = Rect::new(9, 35, 946, 1036);
        let old = Rect::new(965, 35, 946, 1036);
        let (x, y) = position(AREA, (900, 900), &[recent, old]);
        let new = Rect::new(x, y, 900, 900);
        assert_eq!(new.overlap(recent), 0);
        assert!(new.overlap(old) > 0);
    }

    #[test]
    fn a_window_larger_than_the_screen_shows_its_top_left_corner() {
        assert_eq!(position(AREA, (3000, 2000), &[]), (9, 35));
    }

    fn rects() -> impl Strategy<Value = Vec<Rect>> {
        let one =
            (0..1800, 26..1000, 50..1200, 50..900).prop_map(|(x, y, w, h)| Rect::new(x, y, w, h));
        prop::collection::vec(one, 0..7)
    }

    proptest! {
        #[test]
        fn a_new_window_stays_in_the_area(windows in rects(), w in 50..1900, h in 50..1040) {
            let (x, y) = position(AREA, (w, h), &windows);
            prop_assert!(AREA.contains(Rect::new(x, y, w, h)));
        }

        #[test]
        fn a_new_window_overlaps_only_without_free_space(windows in rects(), w in 50..900, h in 50..700) {
            let (x, y) = position(AREA, (w, h), &windows);
            let new = Rect::new(x, y, w, h);
            if windows.iter().any(|window| window.overlap(new) > 0) {
                let inner = AREA.inset(GAP + LINE);
                for y in (inner.y..=inner.bottom() - h).step_by(37) {
                    for x in (inner.x..=inner.right() - w).step_by(41) {
                        let other = Rect::new(x, y, w, h);
                        prop_assert!(windows.iter().any(|window| window.inset(-GAP - 2 * LINE).overlap(other) > 0));
                    }
                }
            }
        }
    }
}
