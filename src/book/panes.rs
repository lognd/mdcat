// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! tmux-like panes: a tree of splits with one focused pane, which can fill the screen alone.

use std::collections::BTreeMap;
use std::mem;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Rect};
use tracing::{event, Level};

/// The narrowest a split may leave a pane, border included.
const MIN_WIDTH: u16 = 20;

/// The lowest a split may leave a pane, border included.
const MIN_HEIGHT: u16 = 5;

/// Identifies a pane for as long as it is open.
pub(crate) type PaneId = usize;

/// How a split divides a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Split {
    /// Left and right halves.
    SideBySide,
    /// Top and bottom halves.
    Stacked,
}

/// Where to move the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// What a key after the prefix asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Split(Split),
    Focus(Direction),
    FocusNext,
    Close,
    Zoom,
}

/// Whether `key` is the prefix of pane commands, Ctrl-b as in tmux.
pub(crate) fn is_prefix(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('b') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// The command bound to `key` after the prefix, if any.
pub(crate) fn command_for(key: KeyEvent) -> Option<Command> {
    let command = match key.code {
        KeyCode::Char('%') => Command::Split(Split::SideBySide),
        KeyCode::Char('"') => Command::Split(Split::Stacked),
        KeyCode::Left => Command::Focus(Direction::Left),
        KeyCode::Right => Command::Focus(Direction::Right),
        KeyCode::Up => Command::Focus(Direction::Up),
        KeyCode::Down => Command::Focus(Direction::Down),
        KeyCode::Char('o') => Command::FocusNext,
        KeyCode::Char('x') => Command::Close,
        KeyCode::Char('z') => Command::Zoom,
        _ => return None,
    };
    Some(command)
}

#[derive(Debug)]
enum Node {
    Leaf(PaneId),
    Branch {
        split: Split,
        first: Box<Node>,
        second: Box<Node>,
    },
}

impl Node {
    /// The leaf `id`, if it is in this tree.
    fn leaf_mut(&mut self, id: PaneId) -> Option<&mut Node> {
        match self {
            Node::Leaf(leaf) if *leaf == id => Some(self),
            Node::Leaf(_) => None,
            Node::Branch { first, second, .. } => {
                first.leaf_mut(id).or_else(|| second.leaf_mut(id))
            }
        }
    }

    /// Every pane with its share of `area`, in reading order of the tree.
    fn layout(&self, area: Rect, panes: &mut Vec<(PaneId, Rect)>) {
        match self {
            Node::Leaf(id) => panes.push((*id, area)),
            Node::Branch {
                split,
                first,
                second,
            } => {
                let (a, b) = halves(area, *split);
                first.layout(a, panes);
                second.layout(b, panes);
            }
        }
    }

    fn first_leaf(&self) -> PaneId {
        match self {
            Node::Leaf(id) => *id,
            Node::Branch { first, .. } => first.first_leaf(),
        }
    }

    /// Remove the leaf `id` below this node, giving its room to its sibling; returns the first
    /// pane of that sibling.
    fn remove(&mut self, id: PaneId) -> Option<PaneId> {
        let Node::Branch { first, second, .. } = self else {
            return None;
        };
        let is_it = |node: &Node| matches!(node, Node::Leaf(leaf) if *leaf == id);
        let sibling = if is_it(first) {
            mem::replace(second.as_mut(), Node::Leaf(id))
        } else if is_it(second) {
            mem::replace(first.as_mut(), Node::Leaf(id))
        } else {
            return first.remove(id).or_else(|| second.remove(id));
        };
        let heir = sibling.first_leaf();
        *self = sibling;
        Some(heir)
    }
}

/// The two parts `split` divides `area` into, the first taking any odd cell.
fn halves(area: Rect, split: Split) -> (Rect, Rect) {
    match split {
        Split::SideBySide => {
            let second = area.width / 2;
            let first = area.width - second;
            (
                Rect {
                    width: first,
                    ..area
                },
                Rect {
                    x: area.x + first,
                    width: second,
                    ..area
                },
            )
        }
        Split::Stacked => {
            let second = area.height / 2;
            let first = area.height - second;
            (
                Rect {
                    height: first,
                    ..area
                },
                Rect {
                    y: area.y + first,
                    height: second,
                    ..area
                },
            )
        }
    }
}

/// The open panes, each holding a `T`; there is always at least one.
#[derive(Debug)]
pub(crate) struct Panes<T> {
    root: Node,
    contents: BTreeMap<PaneId, T>,
    focus: PaneId,
    next_id: PaneId,
    zoomed: bool,
    /// The area of the last draw, which directions and clicks refer to.
    area: Rect,
}

impl<T> Panes<T> {
    /// A single pane holding `content`.
    pub(crate) fn new(content: T) -> Self {
        Panes {
            root: Node::Leaf(0),
            contents: BTreeMap::from([(0, content)]),
            focus: 0,
            next_id: 1,
            zoomed: false,
            area: Rect::ZERO,
        }
    }

    /// The number of open panes.
    pub(crate) fn count(&self) -> usize {
        self.contents.len()
    }

    /// Whether the focused pane fills the screen alone.
    pub(crate) fn is_zoomed(&self) -> bool {
        self.zoomed
    }

    /// The focused pane.
    pub(crate) fn focus(&self) -> PaneId {
        self.focus
    }

    /// What the focused pane holds.
    pub(crate) fn focused(&self) -> &T {
        &self.contents[&self.focus]
    }

    /// What the focused pane holds.
    pub(crate) fn focused_mut(&mut self) -> &mut T {
        self.contents
            .get_mut(&self.focus)
            .expect("the focused pane is open")
    }

    /// What the pane `id` holds, if it is open.
    pub(crate) fn get_mut(&mut self, id: PaneId) -> Option<&mut T> {
        self.contents.get_mut(&id)
    }

    /// What every pane holds.
    pub(crate) fn all_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.contents.values_mut()
    }

    /// Divide `area` among the panes to be drawn: all of them, or the zoomed one.
    pub(crate) fn layout(&mut self, area: Rect) -> Vec<(PaneId, Rect)> {
        self.area = area;
        self.visible()
    }

    fn visible(&self) -> Vec<(PaneId, Rect)> {
        if self.zoomed {
            vec![(self.focus, self.area)]
        } else {
            self.tiled()
        }
    }

    /// Every pane's place in the last drawn area, ignoring zoom.
    fn tiled(&self) -> Vec<(PaneId, Rect)> {
        let mut panes = Vec::new();
        self.root.layout(self.area, &mut panes);
        panes
    }

    /// Split the focused pane, filling the new half with `make` of the focused content and
    /// focusing it. Returns `false`, changing nothing, if the halves would be too small.
    pub(crate) fn split(&mut self, split: Split, make: impl FnOnce(&T) -> T) -> bool {
        let focus = self.focus;
        let Some((_, area)) = self.tiled().into_iter().find(|(id, _)| *id == focus) else {
            return false;
        };
        let (_, smaller) = halves(area, split);
        if smaller.width < MIN_WIDTH || smaller.height < MIN_HEIGHT {
            event!(target: "mdcat::book", Level::DEBUG, ?split, ?area, "Pane too small to split");
            return false;
        }
        let id = self.next_id;
        self.next_id += 1;
        let content = make(self.focused());
        self.contents.insert(id, content);
        if let Some(leaf) = self.root.leaf_mut(focus) {
            *leaf = Node::Branch {
                split,
                first: Box::new(Node::Leaf(focus)),
                second: Box::new(Node::Leaf(id)),
            };
        }
        event!(target: "mdcat::book", Level::DEBUG, ?split, from = focus, new = id, "Split pane");
        self.focus = id;
        self.zoomed = false;
        true
    }

    /// Close the focused pane; returns `false` for the last pane, which stays open.
    pub(crate) fn close(&mut self) -> bool {
        let Some(heir) = self.root.remove(self.focus) else {
            event!(target: "mdcat::book", Level::DEBUG, "The last pane stays open");
            return false;
        };
        event!(target: "mdcat::book", Level::DEBUG, closed = self.focus, focus = heir, "Closed pane");
        self.contents.remove(&self.focus);
        self.focus = heir;
        self.zoomed = false;
        true
    }

    /// Show the focused pane alone, or all panes again; a single pane cannot be zoomed.
    pub(crate) fn toggle_zoom(&mut self) {
        self.zoomed = !self.zoomed && self.count() > 1;
        event!(target: "mdcat::book", Level::DEBUG, zoomed = self.zoomed, "Zoom");
    }

    /// Focus the pane `id`, leaving zoom if that is another pane.
    pub(crate) fn focus_on(&mut self, id: PaneId) {
        if id != self.focus && self.contents.contains_key(&id) {
            event!(target: "mdcat::book", Level::DEBUG, from = self.focus, to = id, "Focus");
            self.focus = id;
            self.zoomed = false;
        }
    }

    /// Focus the pane after the focused one, wrapping around.
    pub(crate) fn focus_next(&mut self) {
        let order = self.tiled();
        let at = order.iter().position(|(id, _)| *id == self.focus);
        if let Some(at) = at {
            self.focus_on(order[(at + 1) % order.len()].0);
        }
    }

    /// Focus the nearest pane beside the focused one in `direction`, if there is one; of
    /// several equally near, the topmost or leftmost.
    pub(crate) fn focus_towards(&mut self, direction: Direction) {
        let panes = self.tiled();
        let Some(&(_, from)) = panes.iter().find(|(id, _)| *id == self.focus) else {
            return;
        };
        let rows = |to: Rect| to.y < from.bottom() && from.y < to.bottom();
        let columns = |to: Rect| to.x < from.right() && from.x < to.right();
        let target = panes
            .iter()
            .filter_map(|&(id, to)| {
                let (beside, distance, across) = match direction {
                    Direction::Left => (
                        rows(to) && to.right() <= from.x,
                        from.x.saturating_sub(to.right()),
                        to.y,
                    ),
                    Direction::Right => (
                        rows(to) && to.x >= from.right(),
                        to.x.saturating_sub(from.right()),
                        to.y,
                    ),
                    Direction::Up => (
                        columns(to) && to.bottom() <= from.y,
                        from.y.saturating_sub(to.bottom()),
                        to.x,
                    ),
                    Direction::Down => (
                        columns(to) && to.y >= from.bottom(),
                        to.y.saturating_sub(from.bottom()),
                        to.x,
                    ),
                };
                beside.then_some((distance, across, id))
            })
            .min();
        if let Some((_, _, id)) = target {
            self.focus_on(id);
        }
    }

    /// The visible pane covering the cell at `column` and `row`, as of the last draw.
    pub(crate) fn pane_at(&self, column: u16, row: u16) -> Option<PaneId> {
        self.visible()
            .into_iter()
            .find(|(_, area)| area.contains(Position::new(column, row)))
            .map(|(id, _)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 80, 20);

    /// Panes laid out on `SCREEN`: 0 on the left, 1 top right, 2 bottom right (focused).
    fn three() -> Panes<char> {
        let mut panes = Panes::new('a');
        panes.layout(SCREEN);
        assert!(panes.split(Split::SideBySide, |_| 'b'));
        assert!(panes.split(Split::Stacked, |_| 'c'));
        panes
    }

    #[test]
    fn splits_halve_the_focused_pane_and_focus_the_new_one() {
        let mut panes = three();
        assert_eq!(panes.focus(), 2);
        assert_eq!(
            panes.layout(SCREEN),
            vec![
                (0, Rect::new(0, 0, 40, 20)),
                (1, Rect::new(40, 0, 40, 10)),
                (2, Rect::new(40, 10, 40, 10)),
            ]
        );
    }

    #[test]
    fn a_split_that_leaves_too_little_room_is_refused() {
        let mut panes = Panes::new(());
        assert!(
            !panes.split(Split::SideBySide, |()| ()),
            "nothing drawn yet"
        );
        panes.layout(Rect::new(0, 0, 39, 9));
        assert!(!panes.split(Split::SideBySide, |()| ()));
        assert!(!panes.split(Split::Stacked, |()| ()));
        assert_eq!(panes.count(), 1);
        panes.layout(Rect::new(0, 0, 40, 10));
        assert!(panes.split(Split::SideBySide, |()| ()));
        assert!(panes.split(Split::Stacked, |()| ()));
    }

    #[test]
    fn focus_moves_by_direction_cycle_and_position() {
        let mut panes = three();
        panes.focus_towards(Direction::Left);
        assert_eq!(panes.focus(), 0);
        panes.focus_towards(Direction::Left);
        assert_eq!(panes.focus(), 0);
        panes.focus_towards(Direction::Right);
        assert_eq!(panes.focus(), 1, "the topmost of two");
        panes.focus_towards(Direction::Down);
        assert_eq!(panes.focus(), 2);
        panes.focus_towards(Direction::Up);
        assert_eq!(panes.focus(), 1);
        panes.focus_next();
        panes.focus_next();
        assert_eq!(panes.focus(), 0);
        assert_eq!(panes.pane_at(79, 19), Some(2));
        assert_eq!(panes.pane_at(0, 20), None);
    }

    #[test]
    fn closing_gives_the_room_to_the_sibling_and_keeps_the_last_pane() {
        let mut panes = three();
        panes.focus_on(0);
        assert!(panes.close());
        assert_eq!(panes.focus(), 1);
        assert_eq!(
            panes.layout(SCREEN),
            vec![(1, Rect::new(0, 0, 80, 10)), (2, Rect::new(0, 10, 80, 10))]
        );
        assert!(panes.close());
        assert_eq!(panes.layout(SCREEN), vec![(2, SCREEN)]);
        assert!(!panes.close());
        assert_eq!(panes.count(), 1);
    }

    #[test]
    fn zoom_shows_only_the_focused_pane_until_focus_moves() {
        let mut panes = three();
        panes.toggle_zoom();
        assert_eq!(panes.layout(SCREEN), vec![(2, SCREEN)]);
        assert_eq!(panes.pane_at(0, 0), Some(2));
        panes.focus_towards(Direction::Left);
        assert!(!panes.is_zoomed());
        assert_eq!(panes.layout(SCREEN).len(), 3);

        let mut single = Panes::new(());
        single.toggle_zoom();
        assert!(!single.is_zoomed());
    }
}
