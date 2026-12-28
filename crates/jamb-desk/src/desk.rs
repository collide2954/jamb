use serde::{Deserialize, Serialize};

use std::collections::HashMap;

use crate::{Direction, Place, Rect, open};

/// The number of workspaces. They have the numbers 1 to 9.
pub const WORKSPACES: u8 = 9;

pub type WindowId = u64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub name: String,
    /// The position of the output in the global space.
    pub rect: Rect,
    pub workspace: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// It holds only in one session.
    #[serde(skip)]
    pub id: WindowId,
    pub workspace: u8,
    pub place: Option<Place>,
    pub hidden: bool,
    /// The floating position, relative to the work area of the output.
    floating: Rect,
}

#[derive(Debug, Default)]
pub struct Desk {
    bar: i32,
    outputs: Vec<Output>,
    active: usize,
    /// In the order of opening, which is also their order in the bar.
    windows: Vec<Window>,
    /// The most recently used window first.
    recent: Vec<WindowId>,
    /// The last workspace of each output, for its next connection.
    last: HashMap<String, u8>,
}

impl Desk {
    /// Creates a desk whose outputs have a bar of `bar` pixels at the top.
    pub fn new(bar: i32) -> Self {
        Self { bar, ..Self::default() }
    }

    pub fn outputs(&self) -> &[Output] {
        &self.outputs
    }

    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|window| window.id == id)
    }

    fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows.iter_mut().find(|window| window.id == id)
    }

    /// The output that the user works on.
    pub fn active_output(&self) -> Option<&Output> {
        self.outputs.get(self.active)
    }

    /// Adds an output or changes its position. It shows its last workspace again if no other output does.
    pub fn connect(&mut self, name: &str, rect: Rect) {
        if let Some(output) = self.outputs.iter_mut().find(|output| output.name == name) {
            output.rect = rect;
            return;
        }
        let shown =
            |workspace: &u8| self.outputs.iter().any(|output| output.workspace == *workspace);
        let last = self.last.get(name).copied().filter(|workspace| !shown(workspace));
        let Some(workspace) = last.or_else(|| (1..=WORKSPACES).find(|workspace| !shown(workspace)))
        else {
            return;
        };
        self.outputs.push(Output { name: name.to_owned(), rect, workspace });
    }

    /// Removes an output. Its workspace keeps the windows, and any other output can show it.
    pub fn disconnect(&mut self, name: &str) {
        let Some(index) = self.outputs.iter().position(|output| output.name == name) else {
            return;
        };
        let output = self.outputs.remove(index);
        self.last.insert(output.name, output.workspace);
        if self.active > index || self.active == self.outputs.len() {
            self.active = self.active.saturating_sub(1);
        }
    }

    /// Makes the output at a position of the global space the active one.
    pub fn activate_output_at(&mut self, x: i32, y: i32) {
        let point = Rect::new(x, y, 1, 1);
        if let Some(index) = self.outputs.iter().position(|output| output.rect.contains(point)) {
            self.active = index;
        }
    }

    pub fn activate_output(&mut self, name: &str) {
        if let Some(index) = self.outputs.iter().position(|output| output.name == name) {
            self.active = index;
        }
    }

    /// Shows a workspace on the active output. Two outputs swap if the other one shows it.
    pub fn show(&mut self, workspace: u8) {
        if !(1..=WORKSPACES).contains(&workspace) {
            return;
        }
        let Some(now) = self.active_output().map(|output| output.workspace) else {
            return;
        };
        if let Some(other) = self.outputs.iter_mut().find(|output| output.workspace == workspace) {
            other.workspace = now;
        }
        if let Some(output) = self.outputs.get_mut(self.active) {
            output.workspace = workspace;
        }
    }

    fn output_of(&self, workspace: u8) -> Option<&Output> {
        self.outputs.iter().find(|output| output.workspace == workspace)
    }

    /// All windows by their last use, the most recent one first.
    pub fn recent(&self) -> &[WindowId] {
        &self.recent
    }

    /// The rectangle of a maximized window on the active output.
    pub fn largest(&self) -> Option<Rect> {
        Some(Place::Maximized.rect(self.work_area(self.active_output()?)))
    }

    /// The part of an output below its bar.
    fn work_area(&self, output: &Output) -> Rect {
        let Rect { x, y, w, h } = output.rect;
        Rect::new(x, y + self.bar, w, h - self.bar)
    }

    /// Adds a window to the active workspace and focuses it.
    pub fn open(&mut self, id: WindowId, size: (i32, i32)) {
        let workspace = self.active_output().map_or(1, |output| output.workspace);
        let area =
            self.output_of(workspace).map_or(Rect::default(), |output| self.work_area(output));
        let others: Vec<Rect> = self
            .recent
            .iter()
            .filter(|other| {
                self.window(**other).is_some_and(|window| window.workspace == workspace)
            })
            .filter_map(|other| self.rect(*other))
            .collect();
        let (x, y) = open::position(area, size, &others);
        let floating = Rect::new(x - area.x, y - area.y, size.0, size.1);
        self.windows.push(Window { id, workspace, place: None, hidden: false, floating });
        self.recent.insert(0, id);
    }

    /// Moves an open window to the workspace and the place of an earlier one.
    pub fn restore(&mut self, earlier: Window) {
        let is_valid = (1..=WORKSPACES).contains(&earlier.workspace);
        if let Some(window) = self.window_mut(earlier.id).filter(|_| is_valid) {
            *window = earlier;
        }
    }

    /// Moves windows below all others. The first one of them was used last.
    pub fn lower(&mut self, windows: &[WindowId]) {
        self.recent.retain(|id| !windows.contains(id));
        let open = |id: &&WindowId| self.windows.iter().any(|window| window.id == **id);
        self.recent.extend(windows.iter().filter(open));
    }

    /// Sets the workspace that an output shows at its next connection.
    pub fn remember(&mut self, output: &str, workspace: u8) {
        if (1..=WORKSPACES).contains(&workspace) {
            self.last.insert(output.to_owned(), workspace);
        }
    }

    pub fn close(&mut self, id: WindowId) {
        self.windows.retain(|window| window.id != id);
        self.recent.retain(|recent| *recent != id);
    }

    /// The position of a visible window in the global space.
    pub fn rect(&self, id: WindowId) -> Option<Rect> {
        let window = self.window(id).filter(|window| !window.hidden)?;
        let area = self.work_area(self.output_of(window.workspace)?);
        Some(match window.place {
            Some(place) => place.rect(area),
            None => Rect {
                x: window.floating.x + area.x,
                y: window.floating.y + area.y,
                ..window.floating
            }
            .moved_into(area),
        })
    }

    /// The visible windows from the lowest to the highest one.
    pub fn stack(&self) -> Vec<(WindowId, Rect)> {
        self.recent.iter().rev().filter_map(|id| Some((*id, self.rect(*id)?))).collect()
    }

    /// The window with the keyboard focus, which is the most recent one on the active output.
    pub fn focused(&self) -> Option<WindowId> {
        let workspace = self.active_output()?.workspace;
        self.recent.iter().copied().find(|id| {
            self.window(*id).is_some_and(|window| window.workspace == workspace && !window.hidden)
        })
    }

    /// Focuses and raises a window. Its workspace appears if no output shows it.
    pub fn focus(&mut self, id: WindowId) {
        let Some(window) = self.window_mut(id) else {
            return;
        };
        window.hidden = false;
        let workspace = window.workspace;
        match self.outputs.iter().position(|output| output.workspace == workspace) {
            Some(index) => self.active = index,
            None => self.show(workspace),
        }
        self.recent.retain(|recent| *recent != id);
        self.recent.insert(0, id);
    }

    /// Focuses the nearest window in a direction, also on another output.
    pub fn focus_towards(&mut self, direction: Direction) {
        let Some(from) = self.focused().and_then(|id| self.rect(id)) else {
            return;
        };
        let (from_x, from_y) = from.center();
        let next = self
            .stack()
            .into_iter()
            .filter_map(|(id, rect)| {
                let (x, y) = rect.center();
                let (right, down) = (x - from_x, y - from_y);
                let (ahead, aside) = match direction {
                    Direction::Left => (-right, down),
                    Direction::Right => (right, down),
                    Direction::Up => (-down, right),
                    Direction::Down => (down, right),
                };
                (ahead > 0).then_some((ahead + 2 * aside.abs(), id))
            })
            .min();
        if let Some((_, id)) = next {
            self.focus(id);
        }
    }

    pub fn hide(&mut self, id: WindowId) {
        if let Some(window) = self.window_mut(id) {
            window.hidden = true;
        }
    }

    /// Moves a window to a workspace. The output keeps its workspace.
    pub fn send(&mut self, id: WindowId, workspace: u8) {
        if let Some(window) = self.window_mut(id).filter(|_| (1..=WORKSPACES).contains(&workspace))
        {
            window.workspace = workspace;
        }
    }

    /// Applies Super and an arrow key to the focused window.
    pub fn place_towards(&mut self, direction: Direction) {
        if let Some(window) = self.focused().and_then(|id| self.window_mut(id)) {
            window.place = Place::after(window.place, direction);
        }
    }

    pub fn set_place(&mut self, id: WindowId, place: Option<Place>) {
        if let Some(window) = self.window_mut(id) {
            window.place = place;
        }
    }

    /// Sets the floating position of a window in the global space, and moves it to the workspace of that output.
    pub fn float(&mut self, id: WindowId, rect: Rect) {
        let (x, y) = rect.center();
        let point = Rect::new(x, y, 1, 1);
        let current = self.window(id).and_then(|window| self.output_of(window.workspace));
        let target = self.outputs.iter().find(|output| output.rect.contains(point)).or(current);
        let Some((workspace, area)) =
            target.map(|output| (output.workspace, self.work_area(output)))
        else {
            return;
        };
        if let Some(window) = self.window_mut(id) {
            window.workspace = workspace;
            window.place = None;
            window.floating = Rect { x: rect.x - area.x, y: rect.y - area.y, ..rect };
        }
    }

    /// Records the size that the app selected for its floating window.
    pub fn resized(&mut self, id: WindowId, (w, h): (i32, i32)) {
        if let Some(window) = self.window_mut(id).filter(|window| window.place.is_none()) {
            window.floating = Rect { w, h, ..window.floating };
        }
    }

    /// The size of the window before it was placed.
    pub fn floating_size(&self, id: WindowId) -> Option<(i32, i32)> {
        self.window(id).map(|window| (window.floating.w, window.floating.h))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const LAPTOP: Rect = Rect::new(0, 0, 1920, 1080);
    const MONITOR: Rect = Rect::new(1920, 0, 2560, 1440);

    fn laptop() -> Desk {
        let mut desk = Desk::new(26);
        desk.connect("eDP-1", LAPTOP);
        desk
    }

    fn shown(desk: &Desk) -> Vec<(&str, u8)> {
        desk.outputs().iter().map(|output| (output.name.as_str(), output.workspace)).collect()
    }

    #[test]
    fn a_new_window_has_the_focus_below_the_bar() {
        let mut desk = laptop();
        desk.open(1, (800, 600));
        desk.open(2, (800, 600));
        assert_eq!(desk.focused(), Some(2));
        assert_eq!(
            desk.stack(),
            [(1, Rect::new(9, 35, 800, 600)), (2, Rect::new(819, 35, 800, 600))]
        );
    }

    #[test]
    fn a_workspace_hides_the_windows_of_the_others() {
        let mut desk = laptop();
        desk.open(1, (800, 600));
        desk.show(2);
        assert_eq!((desk.stack(), desk.focused()), (vec![], None));
        desk.open(2, (800, 600));
        desk.focus(1);
        assert_eq!(shown(&desk), [("eDP-1", 1)]);
        assert_eq!(desk.focused(), Some(1));
        desk.show(0);
        desk.show(10);
        assert_eq!(shown(&desk), [("eDP-1", 1)]);
    }

    #[test]
    fn a_hidden_window_returns_to_its_place() {
        let mut desk = laptop();
        desk.open(1, (800, 600));
        desk.open(2, (800, 600));
        desk.place_towards(Direction::Right);
        let before = desk.rect(2);
        desk.hide(2);
        assert_eq!((desk.rect(2), desk.focused()), (None, Some(1)));
        desk.focus(2);
        assert_eq!((desk.rect(2), desk.focused()), (before, Some(2)));
    }

    #[test]
    fn a_restored_window_has_its_size_from_before() {
        let mut desk = laptop();
        desk.open(1, (800, 600));
        desk.place_towards(Direction::Up);
        assert_eq!(desk.rect(1), Some(Rect::new(9, 35, 1902, 1036)));
        desk.resized(1, (1920, 1054));
        desk.place_towards(Direction::Down);
        assert_eq!(desk.rect(1), Some(Rect::new(9, 35, 800, 600)));
    }

    #[test]
    fn the_focus_moves_to_the_nearest_window() {
        let mut desk = laptop();
        for (id, x) in [(1, 0), (2, 640), (3, 1280)] {
            desk.open(id, (600, 600));
            desk.float(id, Rect::new(x, 100, 600, 600));
        }
        desk.focus_towards(Direction::Left);
        assert_eq!(desk.focused(), Some(2));
        desk.focus_towards(Direction::Left);
        desk.focus_towards(Direction::Left);
        assert_eq!(desk.focused(), Some(1));
        desk.focus_towards(Direction::Up);
        assert_eq!(desk.focused(), Some(1));
        desk.focus_towards(Direction::Right);
        assert_eq!(desk.focused(), Some(2));
    }

    #[test]
    fn two_outputs_swap_their_workspaces() {
        let mut desk = laptop();
        desk.connect("DP-1", MONITOR);
        assert_eq!(shown(&desk), [("eDP-1", 1), ("DP-1", 2)]);
        desk.show(2);
        assert_eq!(shown(&desk), [("eDP-1", 2), ("DP-1", 1)]);
        desk.show(5);
        assert_eq!(shown(&desk), [("eDP-1", 5), ("DP-1", 1)]);
    }

    #[test]
    fn a_workspace_returns_to_its_output() {
        let mut desk = laptop();
        desk.connect("DP-1", MONITOR);
        desk.activate_output_at(2000, 10);
        desk.show(7);
        desk.open(1, (2000, 1200));
        let before = desk.rect(1);
        desk.disconnect("DP-1");
        assert_eq!(desk.active_output().map(|output| output.workspace), Some(1));
        desk.show(7);
        assert!(LAPTOP.contains(Rect { w: 1, h: 1, ..desk.rect(1).unwrap() }));
        desk.show(1);
        desk.connect("DP-1", MONITOR);
        assert_eq!(shown(&desk), [("eDP-1", 1), ("DP-1", 7)]);
        assert_eq!(desk.rect(1), before);
    }

    #[test]
    fn a_window_moves_to_another_output() {
        let mut desk = laptop();
        desk.connect("DP-1", MONITOR);
        desk.open(1, (800, 600));
        desk.float(1, Rect::new(2500, 300, 800, 600));
        assert_eq!(desk.window(1).map(|window| window.workspace), Some(2));
        assert_eq!(desk.rect(1), Some(Rect::new(2500, 300, 800, 600)));
    }

    #[test]
    fn a_desk_without_outputs_keeps_its_windows() {
        let mut desk = laptop();
        desk.open(1, (800, 600));
        desk.disconnect("eDP-1");
        desk.open(2, (400, 300));
        assert_eq!((desk.stack(), desk.focused()), (vec![], None));
        desk.connect("eDP-1", LAPTOP);
        assert_eq!(desk.stack().len(), 2);
    }

    #[derive(Clone, Debug)]
    enum Action {
        Open(i32, i32),
        Close(u64),
        Focus(u64),
        Towards(Direction),
        Place(Direction),
        Hide(u64),
        Send(u64, u8),
        Show(u8),
        Float(u64, i32, i32),
        Plug(bool),
    }

    fn direction() -> impl Strategy<Value = Direction> {
        use Direction::{Down, Left, Right, Up};
        prop::sample::select(vec![Left, Right, Up, Down])
    }

    fn action() -> impl Strategy<Value = Action> {
        prop_oneof![
            (50..2500, 50..1500).prop_map(|(w, h)| Action::Open(w, h)),
            (0..12u64).prop_map(Action::Close),
            (0..12u64).prop_map(Action::Focus),
            direction().prop_map(Action::Towards),
            direction().prop_map(Action::Place),
            (0..12u64).prop_map(Action::Hide),
            (0..12u64, 0..11u8).prop_map(|(id, workspace)| Action::Send(id, workspace)),
            (0..11u8).prop_map(Action::Show),
            (0..12u64, -500..5000, -500..2000).prop_map(|(id, x, y)| Action::Float(id, x, y)),
            any::<bool>().prop_map(Action::Plug),
        ]
    }

    proptest! {
        #[test]
        fn every_visible_window_can_be_reached(actions in prop::collection::vec(action(), 1..60)) {
            let mut desk = laptop();
            let mut next = 0;
            for action in actions {
                match action {
                    Action::Open(w, h) => {
                        desk.open(next, (w, h));
                        next += 1;
                    }
                    Action::Close(id) => desk.close(id),
                    Action::Focus(id) => desk.focus(id),
                    Action::Towards(direction) => desk.focus_towards(direction),
                    Action::Place(direction) => desk.place_towards(direction),
                    Action::Hide(id) => desk.hide(id),
                    Action::Send(id, workspace) => desk.send(id, workspace),
                    Action::Show(workspace) => desk.show(workspace),
                    Action::Float(id, x, y) => desk.float(id, Rect::new(x, y, 700, 500)),
                    Action::Plug(true) => desk.connect("DP-1", MONITOR),
                    Action::Plug(false) => desk.disconnect("DP-1"),
                }
                let mut workspaces: Vec<u8> = desk.outputs().iter().map(|output| output.workspace).collect();
                workspaces.sort_unstable();
                workspaces.dedup();
                prop_assert_eq!(workspaces.len(), desk.outputs().len());
                prop_assert!(desk.active_output().is_some());
                prop_assert!(desk.windows().iter().all(|window| (1..=WORKSPACES).contains(&window.workspace)));
                for (_, rect) in desk.stack() {
                    let corner = Rect { w: 1, h: 1, ..rect };
                    let below_bar = |output: &Output| desk.work_area(output).contains(corner);
                    prop_assert!(desk.outputs().iter().any(below_bar), "{:?}", rect);
                }
                if let Some(focused) = desk.focused() {
                    prop_assert!(desk.rect(focused).is_some());
                }
            }
        }
    }
}
