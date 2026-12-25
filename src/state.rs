use crate::{
    config::{Action, Layout},
    layout::{Rect, Tree},
};
use std::collections::{HashMap, HashSet};

pub const LIMIT: usize = 64;
/// Monitor ID and workspace. The second part is a number, or a desktop GUID in native mode.
pub type Key = (String, u128);

#[derive(Default)]
pub struct Space {
    pub tree: Tree,
    pub focus: usize,
}
/// A requested position. A client can refuse it, so attempts are limited.
#[derive(Clone, Debug)]
pub struct Goal {
    pub target: Rect,
    tries: u8,
    refused: Option<Rect>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Retry,
    Refused,
}
impl Goal {
    const TRIES: u8 = 3;
    pub fn new(target: Rect) -> Self {
        Self {
            target,
            tries: 0,
            refused: None,
        }
    }
    /// Returns whether the client still needs a move from `now` to `target`.
    pub fn aim(&mut self, target: Rect, now: Rect) -> bool {
        if self.target != target || self.refused.is_some_and(|r| r != now) {
            *self = Self::new(target)
        }
        self.refused.is_none() && now != target
    }
    /// Records the result of a move once the client had time to process it.
    pub fn check(&mut self, done: bool, now: Rect) -> Outcome {
        if done {
            *self = Self::new(self.target);
            return Outcome::Done;
        }
        if self.tries < Self::TRIES && self.refused != Some(now) {
            self.tries += 1;
            return Outcome::Retry;
        }
        self.refused = Some(now);
        Outcome::Refused
    }
}
pub struct Client {
    pub pid: u32,
    pub key: Key,
    pub rule: Action,
    pub float: bool,
    pub original: Rect,
    pub full: Option<Rect>,
    pub tiled: bool,
    pub goal: Option<Goal>,
    /// The manager assigned a monitor that the window has not reached yet.
    pub moving: bool,
    /// `SW_HIDE` is queued and the window is still visible.
    pub hiding: bool,
    /// A startup restore from the maximized state is queued.
    pub restoring: bool,
    /// Last observed maximized or fullscreen state.
    pub maximal: bool,
    /// Last reported minimum tracking size.
    pub minimum: (i32, i32),
}
impl Client {
    pub fn new(pid: u32, key: Key, rule: Action, original: Rect) -> Self {
        Self {
            pid,
            key,
            rule,
            float: rule == Action::Float,
            original,
            full: None,
            tiled: false,
            goal: None,
            moving: false,
            hiding: false,
            restoring: false,
            maximal: false,
            minimum: (0, 0),
        }
    }
}
/// Workspace membership without any window system calls.
#[derive(Default)]
pub struct State {
    pub clients: HashMap<usize, Client>,
    pub spaces: HashMap<Key, Space>,
    pub active: HashMap<String, u128>,
    pub counts: HashMap<String, usize>,
}
impl State {
    pub fn connect(&mut self, monitor: &str, current: u128, count: usize) {
        self.active.entry(monitor.into()).or_insert(current);
        self.counts.entry(monitor.into()).or_insert(count);
    }
    pub fn key(&self, monitor: &str) -> Key {
        (monitor.into(), self.active[monitor])
    }
    pub fn is_active(&self, key: &Key) -> bool {
        self.active.get(&key.0) == Some(&key.1)
    }
    pub fn members(&self, key: &Key) -> Vec<usize> {
        let mut ids: Vec<_> = self
            .clients
            .iter()
            .filter(|(_, w)| w.key == *key)
            .map(|(&id, _)| id)
            .collect();
        ids.sort();
        ids
    }
    fn leave(&mut self, id: usize) {
        if let Some(space) = self
            .clients
            .get(&id)
            .and_then(|w| self.spaces.get_mut(&w.key))
        {
            space.tree.remove(id);
            if space.focus == id {
                space.focus = 0
            }
        }
    }
    pub fn detach(&mut self, id: usize) {
        self.leave(id);
        self.clients.remove(&id);
    }
    pub fn migrate(&mut self, id: usize, key: Key) {
        self.leave(id);
        let w = self.clients.get_mut(&id).unwrap();
        w.key = key;
        w.tiled = false;
        w.goal = None
    }
    pub fn resize(&mut self, count: usize) {
        for (name, n) in &mut self.counts {
            *n = count.max(self.active[name] as usize).max(
                self.clients
                    .values()
                    .filter(|w| w.key.0 == *name)
                    .map(|w| w.key.1 as usize)
                    .max()
                    .unwrap_or(1),
            )
        }
    }
    pub fn create(&mut self, monitor: &str) -> Result<(), String> {
        let count = self.counts.get_mut(monitor).ok_or("unknown monitor")?;
        if *count >= LIMIT {
            return Err("workspace limit".into());
        }
        *count += 1;
        Ok(())
    }
    pub fn remove(&mut self, monitor: &str, n: usize) -> Result<(), String> {
        let count = *self.counts.get(monitor).ok_or("unknown monitor")?;
        let key = (monitor.to_string(), n as u128);
        if n <= 1 || n != count || self.is_active(&key) || !self.members(&key).is_empty() {
            return Err("only the last empty inactive workspace can be removed".into());
        }
        self.spaces.remove(&key);
        self.counts.insert(key.0, count - 1);
        Ok(())
    }
    /// Resolves a workspace number and creates missing workspaces when allowed.
    pub fn target(&mut self, monitor: &str, n: usize, create: bool) -> Result<Key, String> {
        let count = self.counts.get_mut(monitor).ok_or("unknown monitor")?;
        if n > *count && !create {
            return Err("workspace does not exist".into());
        }
        *count = (*count).max(n);
        Ok((monitor.into(), n as u128))
    }
    /// Clients to hide when `moved`, or the whole workspace, leaves `key`.
    pub fn outgoing(&self, key: &Key, moved: Option<usize>, follow: bool) -> Vec<usize> {
        let mut ids = self.members(key);
        ids.retain(|&id| follow != (moved == Some(id)));
        ids
    }
    /// The last focused client if it is usable, or the first one that is.
    pub fn preferred(&self, key: &Key, usable: impl Fn(usize) -> bool) -> Option<usize> {
        let focus = self.spaces.get(key).map(|s| s.focus);
        self.members(key)
            .into_iter()
            .filter(|&id| usable(id))
            .min_by_key(|&id| (Some(id) != focus, id))
    }
    /// Moves every client of a missing monitor to `to`. Its visible workspace joins the visible one.
    /// Other workspaces keep their number.
    pub fn disconnect(&mut self, from: &str, to: &str, work: Rect) {
        let mut spaces: Vec<_> = self
            .clients
            .values()
            .filter(|w| w.key.0 == from)
            .map(|w| w.key.1)
            .collect();
        spaces.sort();
        spaces.dedup();
        for n in spaces {
            let old = (from.to_string(), n);
            let new = if self.is_active(&old) {
                self.key(to)
            } else {
                (to.to_string(), n)
            };
            // Desktop GUIDs are not workspace numbers and never fall in this range.
            if new.1 <= LIMIT as u128
                && let Some(count) = self.counts.get_mut(to)
            {
                *count = (*count).max(new.1 as usize)
            }
            let source = self.spaces.remove(&old).unwrap_or_default();
            let space = self.spaces.entry(new.clone()).or_default();
            let whole = space.tree.is_empty();
            if whole {
                space.tree = source.tree
            }
            if space.focus == 0 {
                space.focus = source.focus
            }
            for w in self.clients.values_mut().filter(|w| w.key == old) {
                w.key = new.clone();
                w.tiled &= whole;
                w.goal = None;
                w.moving = true;
                w.original = w.original.clamp(work);
                w.full = w.full.map(|r| r.clamp(work))
            }
        }
    }
    /// Adds or removes a client from its workspace tree.
    pub fn tile(&mut self, id: usize, tiled: bool, area: Rect, l: &Layout) {
        let w = self.clients.get_mut(&id).unwrap();
        if w.tiled == tiled {
            return;
        }
        w.tiled = tiled;
        let space = self.spaces.entry(w.key.clone()).or_default();
        if tiled {
            space
                .tree
                .insert(id, space.focus, area, l.default_split_ratio, l.inner_gap)
        } else {
            space.tree.remove(id);
            w.goal = None
        }
    }
    /// Resizes a tiled window. Stops where a tile would get smaller than its minimum size.
    pub fn resize_tile(
        &mut self,
        id: usize,
        area: Rect,
        l: &Layout,
        side: &str,
        delta: i32,
    ) -> Result<(), String> {
        let small = |id: usize, r: Rect| {
            let (w, h) = self.clients[&id].minimum;
            r.w < w || r.h < h
        };
        let key = &self.clients[&id].key;
        let space = self.spaces.get_mut(key).ok_or("inactive workspace")?;
        let mut tree = space.tree.clone();
        let minimum = |id: usize| self.clients[&id].minimum;
        let moved = tree
            .resize(id, area, l.inner_gap, side, delta, &minimum)
            .ok_or("no matching split")?;
        // Without preserveSplit the new shape can turn a nested split.
        let turned = !l.preserve_split
            && tree
                .arrange(area, l.inner_gap, false)
                .into_iter()
                .any(|(id, r)| small(id, r));
        if !moved || turned {
            return Err("size limit reached".into());
        }
        space.tree = tree;
        Ok(())
    }
    /// Moves the given edges of a tile to the same edges of `to`. Edges without a split stay.
    pub fn drag_tile(
        &mut self,
        id: usize,
        area: Rect,
        l: &Layout,
        to: Rect,
        sides: &[&str],
    ) -> bool {
        let mut moved = false;
        for side in sides {
            let key = &self.clients[&id].key;
            let tile = self
                .spaces
                .get_mut(key)
                .map(|s| s.tree.arrange(area, l.inner_gap, l.preserve_split))
                .unwrap_or_default()
                .into_iter()
                .find(|(i, _)| *i == id);
            let Some((_, tile)) = tile else { return moved };
            let delta = tile.outward(to, side);
            moved |= delta != 0 && self.resize_tile(id, area, l, side, delta).is_ok()
        }
        moved
    }
    /// The edges that follow the pointer. An edge without a split hands over to the opposite one.
    pub fn handles(
        &self,
        id: usize,
        area: Rect,
        l: &Layout,
        grip: [&'static str; 2],
    ) -> Vec<&'static str> {
        let Some(space) = self.spaces.get(&self.clients[&id].key) else {
            return vec![];
        };
        let splits = |side: &str| {
            let mut tree = space.tree.clone();
            tree.resize(id, area, l.inner_gap, side, 0, &|_| (0, 0))
                .is_some()
        };
        grip.into_iter()
            .filter_map(|side| {
                let other = match side {
                    "left" => "right",
                    "right" => "left",
                    "up" => "down",
                    _ => "up",
                };
                [side, other].into_iter().find(|s| splits(s))
            })
            .collect()
    }
    /// Tiled windows of the visible workspaces.
    pub fn tiled(&self) -> HashSet<usize> {
        self.clients
            .iter()
            .filter(|(_, w)| w.tiled && self.is_active(&w.key))
            .map(|(&id, _)| id)
            .collect()
    }
    /// Arranges a workspace. A tile smaller than its client's minimum size becomes floating.
    pub fn arrange(&mut self, key: &Key, area: Rect, l: &Layout) -> Vec<(usize, Rect)> {
        let space = self.spaces.entry(key.clone()).or_default();
        loop {
            let tiles = space.tree.arrange(area, l.inner_gap, l.preserve_split);
            let Some(&(id, _)) = tiles.iter().find(|(id, r)| {
                let (w, h) = self.clients[id].minimum;
                r.w < w.max(1) || r.h < h.max(1)
            }) else {
                return tiles;
            };
            space.tree.remove(id);
            let w = self.clients.get_mut(&id).unwrap();
            w.float = true;
            w.tiled = false;
            w.goal = None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0,
        y: 0,
        w: 1600,
        h: 900,
    };
    fn layout() -> Layout {
        Layout {
            inner_gap: 0,
            outer_gap: 0,
            ..Layout::default()
        }
    }
    fn state() -> State {
        let mut s = State::default();
        s.connect("a", 1, 3);
        s.connect("b", 1, 3);
        s
    }
    fn key(monitor: &str, n: u128) -> Key {
        (monitor.into(), n)
    }
    fn add(s: &mut State, id: usize, k: Key) {
        s.clients
            .insert(id, Client::new(1, k.clone(), Action::Tile, AREA.inset(200)));
        s.tile(id, true, AREA, &layout());
        s.spaces.get_mut(&k).unwrap().focus = id
    }
    fn tiles(s: &mut State, k: &Key) -> Vec<(usize, Rect)> {
        s.arrange(k, AREA, &layout())
    }
    fn resize(s: &mut State, k: &Key, id: usize, delta: i32) {
        assert_eq!(s.clients[&id].key, *k);
        s.resize_tile(id, AREA, &layout(), "right", delta).unwrap()
    }

    #[test]
    fn monitors_keep_independent_trees_and_numbers() {
        let mut s = state();
        for (id, m) in [(1, "a"), (2, "a"), (3, "b"), (4, "b")] {
            add(&mut s, id, key(m, 1))
        }
        let other = tiles(&mut s, &key("b", 1));
        resize(&mut s, &key("a", 1), 1, 200);
        assert_eq!(tiles(&mut s, &key("a", 1))[0].1.w, 1000);
        s.active.insert("a".into(), 2);
        s.create("a").unwrap();
        assert_eq!((s.counts["a"], s.counts["b"]), (4, 3));
        assert_eq!(s.key("b"), key("b", 1));
        assert_eq!(tiles(&mut s, &key("b", 1)), other);
        assert!(tiles(&mut s, &key("a", 2)).is_empty());
        // Returning keeps the ratio, and both workspaces keep their clients.
        s.active.insert("a".into(), 1);
        assert_eq!(tiles(&mut s, &key("a", 1))[0].1.w, 1000);
        assert_eq!(s.members(&key("a", 1)), [1, 2]);
    }
    #[test]
    fn create_and_remove_respect_their_bounds() {
        let mut s = state();
        assert!(s.remove("a", 1).is_err());
        assert!(s.remove("a", 2).is_err());
        assert!(s.remove("missing", 1).is_err());
        add(&mut s, 1, key("a", 3));
        assert!(s.remove("a", 3).is_err());
        s.detach(1);
        s.active.insert("a".into(), 3);
        assert!(s.remove("a", 3).is_err());
        s.active.insert("a".into(), 1);
        s.remove("a", 3).unwrap();
        assert_eq!((s.counts["a"], s.counts["b"]), (2, 3));
        assert!(s.target("a", 5, false).is_err());
        assert_eq!(s.counts["a"], 2);
        assert_eq!(s.target("a", 5, true).unwrap(), key("a", 5));
        assert_eq!(s.counts["a"], 5);
        while s.counts["a"] < LIMIT {
            s.create("a").unwrap()
        }
        assert!(s.create("a").is_err());
        add(&mut s, 2, key("a", 7));
        s.resize(4);
        assert_eq!((s.counts["a"], s.counts["b"]), (7, 4));
    }
    #[test]
    fn follow_setting_selects_what_hides() {
        let mut s = state();
        for id in 1..=3 {
            add(&mut s, id, key("a", 1))
        }
        add(&mut s, 4, key("b", 1));
        let from = key("a", 1);
        assert_eq!(s.outgoing(&from, None, true), [1, 2, 3]);
        assert_eq!(s.outgoing(&from, Some(2), false), [2]);
        assert_eq!(s.outgoing(&from, Some(2), true), [1, 3]);
        assert!(s.outgoing(&key("a", 2), None, true).is_empty());
    }
    #[test]
    fn moves_update_focus_ratios_and_occupancy() {
        let mut s = state();
        for id in 1..=3 {
            add(&mut s, id, key("a", 1))
        }
        resize(&mut s, &key("a", 1), 1, 160);
        s.migrate(3, key("b", 2));
        s.tile(3, true, AREA, &layout());
        assert_eq!(s.spaces[&key("a", 1)].focus, 0);
        assert_eq!(s.preferred(&key("a", 1), |_| true), Some(1));
        let left = tiles(&mut s, &key("a", 1));
        assert_eq!(left.len(), 2);
        assert_eq!(left[0].1.w, 960);
        assert_eq!(tiles(&mut s, &key("b", 2)), [(3, AREA)]);
        // A floating client changes workspace without entering a tree.
        s.tile(2, false, AREA, &layout());
        s.clients.get_mut(&2).unwrap().float = true;
        s.migrate(2, key("b", 2));
        assert_eq!(s.members(&key("b", 2)), [2, 3]);
        assert_eq!(tiles(&mut s, &key("b", 2)).len(), 1);
        assert!(s.clients[&2].float);
    }
    #[test]
    fn preferred_focus_skips_unusable_clients() {
        let mut s = state();
        for id in 1..=3 {
            add(&mut s, id, key("a", 1))
        }
        assert_eq!(s.preferred(&key("a", 1), |_| true), Some(3));
        assert_eq!(s.preferred(&key("a", 1), |id| id != 3), Some(1));
        assert_eq!(s.preferred(&key("a", 1), |_| false), None);
        s.detach(3);
        assert_eq!(s.preferred(&key("a", 1), |_| true), Some(1));
    }
    #[test]
    fn minimized_client_returns_next_to_the_focused_tile() {
        let mut s = state();
        for id in 1..=3 {
            add(&mut s, id, key("a", 1))
        }
        s.tile(2, false, AREA, &layout());
        // The sibling takes the free half.
        assert_eq!(tiles(&mut s, &key("a", 1))[1].1.h, 900);
        s.spaces.get_mut(&key("a", 1)).unwrap().focus = 1;
        s.tile(2, true, AREA, &layout());
        let ids: Vec<_> = tiles(&mut s, &key("a", 1))
            .iter()
            .map(|(id, r)| (*id, r.x))
            .collect();
        assert_eq!(ids, [(1, 0), (2, 0), (3, 800)]);
    }
    #[test]
    fn small_workspaces_float_clients_that_cannot_fit() {
        let mut s = state();
        for id in 1..=4 {
            add(&mut s, id, key("a", 1));
            s.clients.get_mut(&id).unwrap().minimum = (700, 700)
        }
        let kept = tiles(&mut s, &key("a", 1));
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().all(|(_, r)| r.w >= 700 && r.h >= 700));
        assert_eq!(s.clients.values().filter(|w| w.float).count(), 2);
        assert_eq!(tiles(&mut s, &key("a", 1)), kept);
        for w in s.clients.values_mut() {
            w.minimum = (5000, 5000)
        }
        assert!(tiles(&mut s, &key("a", 1)).is_empty());
    }
    #[test]
    fn disconnect_keeps_hidden_workspaces_reachable() {
        let mut s = state();
        s.active.insert("a".into(), 2);
        s.active.insert("b".into(), 3);
        for (id, k) in [
            (1, key("a", 2)),
            (2, key("b", 3)),
            (3, key("b", 1)),
            (4, key("b", 1)),
            (5, key("b", 2)),
        ] {
            add(&mut s, id, k)
        }
        s.target("b", 6, true).unwrap();
        add(&mut s, 6, key("b", 6));
        resize(&mut s, &key("b", 1), 3, 160);
        let moved = tiles(&mut s, &key("b", 1));
        let w = s.clients.get_mut(&5).unwrap();
        w.original = Rect { x: 9000, ..AREA };
        w.full = Some(w.original);
        s.disconnect("b", "a", AREA);
        assert_eq!(s.members(&key("a", 2)), [1, 2, 5]);
        assert_eq!(s.members(&key("a", 1)), [3, 4]);
        assert_eq!(s.members(&key("a", 6)), [6]);
        assert_eq!(s.counts["a"], 6);
        assert_eq!(s.active["a"], 2);
        // An empty destination takes the whole tree with its ratio and focus.
        assert_eq!(tiles(&mut s, &key("a", 1)), moved);
        assert_eq!(s.spaces[&key("a", 1)].focus, 4);
        assert!(s.clients[&3].tiled && !s.clients[&2].tiled);
        assert_eq!(s.spaces[&key("a", 2)].focus, 1);
        assert_eq!(s.clients[&5].original, AREA);
        assert_eq!(s.clients[&5].full, Some(AREA));
        assert!(s.clients[&5].moving && !s.clients[&1].moving);
        for id in [2, 5] {
            s.tile(id, true, AREA, &layout())
        }
        assert_eq!(tiles(&mut s, &key("a", 2)).len(), 3);
        // The old monitor starts empty and keeps its own numbers when it returns.
        s.connect("b", 1, 3);
        assert_eq!((s.active["b"], s.counts["b"]), (3, 6));
        assert!(s.members(&key("b", 3)).is_empty());
        assert!(tiles(&mut s, &key("b", 3)).is_empty());
    }
    #[test]
    fn resizing_never_pushes_a_neighbor_out_of_the_layout() {
        let mut s = state();
        let k = key("a", 1);
        for id in 1..=3 {
            add(&mut s, id, k.clone());
            s.clients.get_mut(&id).unwrap().minimum = (300, 200)
        }
        for (id, side) in [(1, "width"), (2, "width"), (2, "height"), (3, "height")] {
            for delta in [50, -50] {
                while s.resize_tile(id, AREA, &layout(), side, delta).is_ok() {}
                assert_eq!(tiles(&mut s, &k).len(), 3, "{id} {side} {delta}");
                assert!(s.clients.values().all(|w| w.tiled && !w.float))
            }
        }
        assert_eq!(
            s.resize_tile(1, AREA, &layout(), "height", 50),
            Err("no matching split".into())
        );
        // Splits that follow the shape can turn while the size changes.
        let follow = Layout {
            preserve_split: false,
            ..layout()
        };
        for delta in [50, -50] {
            while s.resize_tile(1, AREA, &follow, "width", delta).is_ok() {}
            assert_eq!(s.arrange(&k, AREA, &follow).len(), 3)
        }
    }
    #[test]
    fn dragged_edges_survive_retiling_and_workspace_switches() {
        let mut s = state();
        let k = key("a", 1);
        for id in 1..=3 {
            add(&mut s, id, k.clone());
            s.clients.get_mut(&id).unwrap().minimum = (300, 200)
        }
        // Window 2 fills the upper right quarter.
        let start = tiles(&mut s, &k)[1].1;
        let now = start
            .pull("left", (-120, 70), (0, 0))
            .pull("down", (-120, 70), (0, 0));
        let sides = start.resized(now);
        assert_eq!(sides, ["left", "down"]);
        assert!(s.drag_tile(2, AREA, &layout(), now, &sides));
        let after = tiles(&mut s, &k);
        assert_eq!(after[1].1, now);
        assert_eq!(after[0].1.w, 680);
        s.active.insert("a".into(), 2);
        s.active.insert("a".into(), 1);
        assert_eq!(tiles(&mut s, &k), after);
        // An outer edge has no split. A neighbor stops at its minimum size.
        let outer = now.pull("right", (90, 0), (0, 0));
        assert!(!s.drag_tile(2, AREA, &layout(), outer, &["right"]));
        let far = now.pull("left", (-900, 0), (0, 0));
        assert!(s.drag_tile(2, AREA, &layout(), far, &["left"]));
        assert_eq!(tiles(&mut s, &k)[0].1.w, 300);
        s.tile(2, false, AREA, &layout());
        assert!(!s.drag_tile(2, AREA, &layout(), start, &["left"]));
    }
    #[test]
    fn gestures_hold_the_nearest_movable_edges() {
        let mut s = state();
        let k = key("a", 1);
        add(&mut s, 1, k.clone());
        let l = layout();
        assert!(s.handles(1, AREA, &l, ["left", "up"]).is_empty());
        for id in 2..=3 {
            add(&mut s, id, k.clone())
        }
        // `1 | (2 / 3)`
        assert_eq!(s.handles(1, AREA, &l, ["left", "up"]), ["right"]);
        assert_eq!(s.handles(2, AREA, &l, ["right", "up"]), ["left", "down"]);
        assert_eq!(s.handles(3, AREA, &l, ["left", "up"]), ["left", "up"]);
        // Each position is absolute, so skipped pointer events do not change the result.
        let start = tiles(&mut s, &k)[2].1;
        for d in [(10, -10), (300, 90), (-200, -60)] {
            let sides = ["left", "up"];
            let to = sides.iter().fold(start, |r, side| r.pull(side, d, (0, 0)));
            s.drag_tile(3, AREA, &l, to, &sides);
            assert_eq!(tiles(&mut s, &k)[2].1, to)
        }
    }
    #[test]
    fn refused_positions_stop_until_something_changes() {
        let target = AREA;
        let stuck = AREA.inset(50);
        let mut g = Goal::new(target);
        assert!(g.aim(target, stuck));
        for _ in 0..Goal::TRIES {
            assert_eq!(g.check(false, stuck), Outcome::Retry)
        }
        assert_eq!(g.check(false, stuck), Outcome::Refused);
        assert!(!g.aim(target, stuck));
        assert_eq!(g.check(false, stuck), Outcome::Refused);
        // A user move or a new target allows another attempt.
        assert!(g.aim(target, AREA.inset(80)));
        assert_eq!(g.check(true, target), Outcome::Done);
        assert!(!g.aim(target, target));
        assert!(g.aim(stuck, target));
    }
}
