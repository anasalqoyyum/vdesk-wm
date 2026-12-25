use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Rect {
    pub fn inset(self, g: i32) -> Self {
        Self {
            x: self.x + g,
            y: self.y + g,
            w: self.w - 2 * g,
            h: self.h - 2 * g,
        }
    }
    pub fn split(self, horizontal: bool, ratio: f32, gap: i32) -> (Self, Self) {
        let mut a = self;
        let mut b = self;
        if horizontal {
            a.w = ((self.w - gap) as f32 * ratio).round() as i32;
            b.x += a.w + gap;
            b.w -= a.w + gap
        } else {
            a.h = ((self.h - gap) as f32 * ratio).round() as i32;
            b.y += a.h + gap;
            b.h -= a.h + gap
        }
        (a, b)
    }
    pub fn distance(self, b: Self, d: &str) -> Option<i64> {
        let x = i64::from(b.x - self.x) * 2 + i64::from(b.w - self.w);
        let y = i64::from(b.y - self.y) * 2 + i64::from(b.h - self.h);
        let (along, across) = match d {
            "left" => (-x, y),
            "right" => (x, y),
            "up" => (-y, x),
            _ => (y, x),
        };
        (along > 0).then_some(along + across.abs() * 2)
    }
    /// Whether `b` shares the range across the direction, and the empty space towards it and beside
    /// it.
    pub fn gaps(self, b: Self, d: &str) -> (bool, i64, i64) {
        let gap = |a: i32, n: i32, b: i32, m: i32| i64::from((b - a - n).max(a - b - m));
        let x = gap(self.x, self.w, b.x, b.w);
        let y = gap(self.y, self.h, b.y, b.h);
        let (along, across) = if matches!(d, "left" | "right") {
            (x, y)
        } else {
            (y, x)
        };
        (across < 0, along.max(0), across.max(0))
    }
    /// Sorts candidates in a direction. Windows beside the starting range come last.
    pub fn rank(self, b: Self, d: &str) -> (bool, i64, i64, i64, i32, i32) {
        let (aligned, along, across) = self.gaps(b, d);
        let x = (i64::from(b.x - self.x) * 2 + i64::from(b.w - self.w)).abs();
        let y = (i64::from(b.y - self.y) * 2 + i64::from(b.h - self.h)).abs();
        let (beside, ahead) = if matches!(d, "left" | "right") {
            (y, x)
        } else {
            (x, y)
        };
        (!aligned, along + across, beside, ahead, b.y, b.x)
    }
    /// Whether `b` lies in a direction. A neighbor that starts at the same edge does not.
    fn faces(self, b: Self, d: &str) -> bool {
        let beyond = match d {
            "left" => b.x < self.x,
            "right" => b.x + b.w > self.x + self.w,
            "up" => b.y < self.y,
            _ => b.y + b.h > self.y + self.h,
        };
        self.distance(b, d).is_some() && (beyond || self.overlap(b) > 0)
    }
    pub fn contains(self, (x, y): (i32, i32)) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }
    /// The edges next to a point.
    pub fn grip(self, (x, y): (i32, i32)) -> [&'static str; 2] {
        [
            if x < self.x + self.w / 2 {
                "left"
            } else {
                "right"
            },
            if y < self.y + self.h / 2 {
                "up"
            } else {
                "down"
            },
        ]
    }
    /// The edges that a resize moved. A move shifts both edges of an axis, even when another DPI
    /// changes the size.
    pub fn resized(self, now: Self) -> Vec<&'static str> {
        let mut sides = vec![];
        for (low, high, a, b) in [
            (
                "left",
                "right",
                self.x != now.x,
                self.x + self.w != now.x + now.w,
            ),
            (
                "up",
                "down",
                self.y != now.y,
                self.y + self.h != now.y + now.h,
            ),
        ] {
            match (a, b) {
                (true, true) => return vec![],
                (true, false) => sides.push(low),
                (false, true) => sides.push(high),
                _ => {}
            }
        }
        sides
    }
    /// How far an edge has to move outward to reach the same edge of `to`.
    pub fn outward(self, to: Self, side: &str) -> i32 {
        match side {
            "left" => self.x - to.x,
            "right" => to.x + to.w - self.x - self.w,
            "up" => self.y - to.y,
            _ => to.y + to.h - self.y - self.h,
        }
    }
    /// Moves one edge outward. The opposite edge stays when the size reaches `min`.
    pub fn stretch(self, side: &str, by: i32, min: (i32, i32)) -> Self {
        let mut r = self;
        if matches!(side, "left" | "right") {
            r.w = (self.w + by).max(min.0.max(1).min(self.w));
            if side == "left" {
                r.x -= r.w - self.w
            }
        } else {
            r.h = (self.h + by).max(min.1.max(1).min(self.h));
            if side == "up" {
                r.y -= r.h - self.h
            }
        }
        r
    }
    /// Resizes a floating window by an edge, or by `width` or `height`. A window inside the work
    /// area stays inside.
    pub fn adjust(self, side: &str, delta: i32, min: (i32, i32), work: Self) -> Self {
        let edge = match side {
            "width" => "right",
            "height" => "down",
            _ => side,
        };
        let r = self.stretch(edge, delta, min);
        if self.clamp(work) == self {
            r.clamp(work)
        } else {
            r
        }
    }
    /// Moves one edge to follow the pointer.
    pub fn pull(self, side: &str, (dx, dy): (i32, i32), min: (i32, i32)) -> Self {
        let by = match side {
            "left" => -dx,
            "right" => dx,
            "up" => -dy,
            _ => dy,
        };
        self.stretch(side, by, min)
    }
    /// Width and height of the shared area, or zero.
    pub fn shared(self, b: Self) -> (i32, i32) {
        let w = (self.x + self.w).min(b.x + b.w) - self.x.max(b.x);
        let h = (self.y + self.h).min(b.y + b.h) - self.y.max(b.y);
        if w > 0 && h > 0 { (w, h) } else { (0, 0) }
    }
    pub fn overlap(self, b: Self) -> i64 {
        let (w, h) = self.shared(b);
        i64::from(w) * i64::from(h)
    }
    pub fn clamp(self, area: Self) -> Self {
        let w = self.w.min(area.w);
        let h = self.h.min(area.h);
        Self {
            x: self.x.clamp(area.x, area.x + area.w - w),
            y: self.y.clamp(area.y, area.y + area.h - h),
            w,
            h,
        }
    }
}
/// The nearest window in a direction.
pub fn nearest(
    from: Rect,
    d: &str,
    windows: impl IntoIterator<Item = (usize, Rect)>,
) -> Option<usize> {
    let facing = windows.into_iter().filter(|(_, r)| from.faces(*r, d));
    closest(from, d, facing)
}
/// The nearest window among candidates that already lie in the direction.
pub fn closest(
    from: Rect,
    d: &str,
    windows: impl IntoIterator<Item = (usize, Rect)>,
) -> Option<usize> {
    let best = windows
        .into_iter()
        .min_by_key(|&(id, r)| (from.rank(r, d), id));
    best.map(|(id, _)| id)
}
/// The window after or before the current one.
pub fn cycle(ids: &[usize], current: usize, forward: bool) -> Option<usize> {
    let n = ids.len();
    let next = |i| (i + if forward { 1 } else { n - 1 }) % n;
    let i = ids.iter().position(|&i| i == current).map_or(0, next);
    ids.get(i).copied()
}
/// Minimum width and height of a window.
type Minimum<'a> = &'a dyn Fn(usize) -> (i32, i32);
#[derive(Clone, Debug)]
enum Node {
    Leaf(usize),
    Split {
        horizontal: bool,
        ratio: f32,
        children: Box<[Node; 2]>,
    },
}
impl Node {
    fn has(&self, id: usize) -> bool {
        match self {
            Self::Leaf(i) => *i == id,
            Self::Split { children, .. } => children.iter().any(|c| c.has(id)),
        }
    }
    fn insert(&mut self, id: usize, focus: usize, area: Rect, default: f32, gap: i32) {
        match self {
            Self::Leaf(old) => {
                *self = Self::Split {
                    horizontal: area.w >= area.h,
                    ratio: default,
                    children: Box::new([Self::Leaf(*old), Self::Leaf(id)]),
                }
            }
            Self::Split {
                horizontal,
                ratio,
                children,
            } => {
                let (a, b) = area.split(*horizontal, *ratio, gap);
                let i = usize::from(!children[0].has(focus));
                children[i].insert(id, focus, [a, b][i], default, gap)
            }
        }
    }
    fn remove(&mut self, id: usize) {
        if let Self::Split { children, .. } = self {
            for i in 0..2 {
                if matches!(children[i],Self::Leaf(n) if n==id) {
                    *self = std::mem::replace(&mut children[1 - i], Self::Leaf(0));
                    return;
                }
                children[i].remove(id)
            }
        }
    }
    fn arrange(&mut self, r: Rect, g: i32, preserve: bool, out: &mut Vec<(usize, Rect)>) {
        match self {
            Self::Leaf(id) => out.push((*id, r)),
            Self::Split {
                horizontal,
                ratio,
                children,
            } => {
                if !preserve {
                    *horizontal = r.w >= r.h
                }
                let (a, b) = r.split(*horizontal, *ratio, g);
                children[0].arrange(a, g, preserve, out);
                children[1].arrange(b, g, preserve, out)
            }
        }
    }
    fn toggle(&mut self, id: usize) -> bool {
        let Self::Split {
            horizontal,
            children,
            ..
        } = self
        else {
            return false;
        };
        let i = usize::from(!children[0].has(id));
        if !children[i].toggle(id) {
            *horizontal = !*horizontal
        }
        true
    }
    /// Smallest extent that keeps every window at its minimum with the current ratios.
    fn need(&self, along: bool, g: i32, min: Minimum) -> i32 {
        match self {
            Self::Leaf(id) => {
                let (w, h) = min(*id);
                if along { w } else { h }.max(1)
            }
            Self::Split {
                horizontal,
                ratio,
                children,
            } => {
                let [a, b] = [0, 1].map(|i: usize| children[i].need(along, g, min));
                if *horizontal != along {
                    return a.max(b);
                }
                let ratio = f64::from(*ratio);
                let size = (f64::from(a) / ratio).max(f64::from(b) / (1. - ratio));
                (size - 1e-3).ceil() as i32 + g
            }
        }
    }
    /// Moves the nearest split that matches `side`. Returns `None` without one, or whether it moved.
    fn resize(
        &mut self,
        id: usize,
        r: Rect,
        g: i32,
        side: &str,
        delta: i32,
        min: Minimum,
    ) -> Option<bool> {
        let Self::Split {
            horizontal,
            ratio,
            children,
        } = self
        else {
            return None;
        };
        let i = usize::from(!children[0].has(id));
        let (a, b) = r.split(*horizontal, *ratio, g);
        if let Some(moved) = children[i].resize(id, [a, b][i], g, side, delta, min) {
            return Some(moved);
        }
        let matches = match side {
            "width" => *horizontal,
            "height" => !*horizontal,
            "left" => *horizontal && i == 1,
            "right" => *horizontal && i == 0,
            "up" => !*horizontal && i == 1,
            _ => !*horizontal && i == 0,
        };
        if !matches {
            return None;
        }
        let size = if *horizontal { r.w } else { r.h } - g;
        let first = (size as f32 * *ratio).round() as i32;
        let margin = (size as f32 * 0.05).ceil() as i32;
        let [low, high] = [0, 1].map(|i: usize| children[i].need(*horizontal, g, min).max(margin));
        let next = first + if i == 0 { delta } else { -delta };
        // A limit stops the split. It never moves the split the other way.
        let next = if next > first {
            next.min(size - high).max(first)
        } else {
            next.max(low).min(first)
        };
        if next != first {
            *ratio = next as f32 / size as f32
        }
        Some(next != first)
    }
    fn swap(&mut self, a: usize, b: usize) {
        match self {
            Self::Leaf(id) => {
                if *id == a {
                    *id = b
                } else if *id == b {
                    *id = a
                }
            }
            Self::Split { children, .. } => {
                for c in children.iter_mut() {
                    c.swap(a, b)
                }
            }
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct Tree(Option<Node>);
impl Tree {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    /// Whether both trees hold the same windows in the same slots.
    pub fn matches(&self, other: &Self) -> bool {
        fn same(a: &Node, b: &Node) -> bool {
            match (a, b) {
                (Node::Leaf(a), Node::Leaf(b)) => a == b,
                (Node::Split { children: a, .. }, Node::Split { children: b, .. }) => {
                    a.iter().zip(b.iter()).all(|(a, b)| same(a, b))
                }
                _ => false,
            }
        }
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => same(a, b),
            (None, None) => true,
            _ => false,
        }
    }
    pub fn insert(&mut self, id: usize, focus: usize, area: Rect, ratio: f32, gap: i32) {
        if let Some(n) = &mut self.0 {
            if !n.has(id) {
                // Initial discovery has no focused tile. Split the largest available one.
                let focus = if n.has(focus) {
                    focus
                } else {
                    let mut tiles = Vec::new();
                    n.arrange(area, gap, true, &mut tiles);
                    tiles
                        .into_iter()
                        .max_by_key(|(_, r)| i64::from(r.w.max(0)) * i64::from(r.h.max(0)))
                        .unwrap()
                        .0
                };
                n.insert(id, focus, area, ratio, gap)
            }
        } else {
            self.0 = Some(Node::Leaf(id))
        }
    }
    pub fn remove(&mut self, id: usize) {
        if matches!(self.0,Some(Node::Leaf(i)) if i==id) {
            self.0 = None
        } else if let Some(n) = &mut self.0 {
            n.remove(id)
        }
    }
    pub fn arrange(&mut self, r: Rect, g: i32, preserve: bool) -> Vec<(usize, Rect)> {
        let mut out = vec![];
        if let Some(n) = &mut self.0 {
            n.arrange(r, g, preserve, &mut out)
        }
        out
    }
    /// Turns the split around a window.
    pub fn toggle(&mut self, id: usize) -> bool {
        self.0.as_mut().is_some_and(|n| n.has(id) && n.toggle(id))
    }
    /// Resizes a window by an edge, or by `width` or `height` on whichever side can move. Returns
    /// `None` without a matching split, or whether anything moved.
    pub fn resize(
        &mut self,
        id: usize,
        r: Rect,
        g: i32,
        side: &str,
        delta: i32,
        min: Minimum,
    ) -> Option<bool> {
        let node = self.0.as_mut().filter(|n| n.has(id))?;
        node.resize(id, r, g, side, delta, min)
    }
    /// Moves a window next to `other`, before it for `left` and `up`.
    pub fn shift(&mut self, id: usize, other: usize, d: &str, r: Rect, ratio: f32, g: i32) {
        self.remove(id);
        self.insert(id, other, r, ratio, g);
        if matches!(d, "left" | "up") {
            self.swap(id, other)
        }
    }
    pub fn swap(&mut self, a: usize, b: usize) {
        if let Some(n) = &mut self.0
            && n.has(a)
            && n.has(b)
        {
            n.swap(a, b)
        }
    }
}

#[cfg(test)]
fn change(t: &mut Tree, id: usize, r: Rect, g: i32, side: &str, delta: i32) -> bool {
    t.resize(id, r, g, side, delta, &|_| (0, 0)) == Some(true)
}
#[test]
fn nested_resize_swap_collapse() {
    let r = Rect {
        x: -1000,
        y: 0,
        w: 1000,
        h: 800,
    }
    .inset(5);
    let mut t = Tree::default();
    for id in 1..=3 {
        t.insert(id, id - 1, r, 0.5, 10)
    }
    assert!(change(&mut t, 2, r, 10, "down", 40));
    t.swap(2, 3);
    let a = t.arrange(r, 10, true);
    assert_eq!(
        a[1],
        (
            3,
            Rect {
                x: -495,
                y: 5,
                w: 490,
                h: 430
            }
        )
    );
    assert_eq!(a[2].1.y, 445);
    t.remove(3);
    assert_eq!(t.arrange(r, 10, true)[1].1.h, 790);
    t.remove(1);
    assert_eq!(t.arrange(r, 10, true), [(2, r)]);
    t.remove(2);
    assert!(t.arrange(r, 10, true).is_empty());
}

#[test]
fn orientation_can_follow_the_monitor_or_stay_fixed() {
    let wide = Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 400,
    };
    let tall = Rect {
        w: 400,
        h: 800,
        ..wide
    };
    let mut tree = Tree::default();
    tree.insert(1, 0, wide, 0.5, 0);
    tree.insert(2, 1, wide, 0.5, 0);
    assert_eq!(tree.arrange(tall, 0, true)[1].1.x, 200);
    assert_eq!(tree.arrange(tall, 0, false)[1].1.y, 400);
    assert!(!change(&mut tree, 1, tall, 0, "up", 20));
    assert!(change(&mut tree, 1, tall, 0, "down", 20));
    assert_eq!(tree.arrange(tall, 0, true)[1].1.y, 420);
}
#[test]
fn resizing_a_nested_tile_can_change_an_outer_split() {
    let r = Rect {
        x: 0,
        y: 0,
        w: 1000,
        h: 800,
    };
    let mut t = Tree::default();
    for i in 1..=3 {
        t.insert(i, i - 1, r, 0.5, 0)
    }
    assert!(change(&mut t, 3, r, 0, "left", 100));
    let tiles = t.arrange(r, 0, true);
    assert_eq!(tiles[0].1.w, 400);
    assert_eq!(tiles[1].1.w, 600);
    assert_eq!(tiles[2].1.w, 600);
    assert_eq!(tiles[2].1.h, 400);
}

#[test]
fn existing_windows_share_space_before_focus_is_known() {
    let area = Rect {
        x: 0,
        y: 0,
        w: 1600,
        h: 1000,
    };
    let mut tree = Tree::default();
    for id in 1..=4 {
        tree.insert(id, 0, area, 0.5, 0)
    }
    let tiles = tree.arrange(area, 0, true);
    assert_eq!(tiles.len(), 4);
    assert!(tiles.iter().all(|(_, r)| r.w == 800 && r.h == 500));
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: -1010,
        y: 0,
        w: 1010,
        h: 810,
    };
    const GAP: i32 = 10;
    fn free(_: usize) -> (i32, i32) {
        (0, 0)
    }
    /// `1 | (2 / (3 | 4))`: windows 1 and 2 are 500 wide, 3 and 4 are 245 wide.
    fn nested() -> Tree {
        let mut t = Tree::default();
        for id in 1..=4 {
            t.insert(id, id - 1, AREA, 0.5, GAP)
        }
        t
    }
    fn tiles(t: &mut Tree) -> Vec<(usize, Rect)> {
        let mut v = t.arrange(AREA, GAP, true);
        v.sort_by_key(|(id, _)| *id);
        v
    }
    fn tile(t: &mut Tree, id: usize) -> Rect {
        tiles(t)[id - 1].1
    }
    fn go(t: &mut Tree, id: usize, d: &str) -> Option<usize> {
        nearest(tile(t, id), d, tiles(t))
    }
    fn size(t: &mut Tree, id: usize, side: &str) -> i32 {
        let r = tile(t, id);
        if side == "width" { r.w } else { r.h }
    }

    #[test]
    fn directions_in_a_nested_tree() {
        let mut t = nested();
        assert_eq!(tile(&mut t, 3).w + tile(&mut t, 4).w + GAP, 500);
        for (id, left, right, up, down) in [
            // Windows 2 and 3 are equally close. The center of 3 is nearer.
            (1, None, Some(3), None, None),
            (2, Some(1), None, None, Some(3)),
            (3, Some(1), Some(4), Some(2), None),
            (4, Some(3), None, Some(2), None),
        ] {
            let found = ["left", "right", "up", "down"].map(|d| go(&mut t, id, d));
            assert_eq!(found, [left, right, up, down], "{id}")
        }
    }
    #[test]
    fn directions_in_uneven_layouts() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        // A tall window must reach the small column beside it, not the taller one behind it.
        let columns = [
            (1, r(0, 0, 1280, 1440)),
            (2, r(1280, 0, 640, 720)),
            (3, r(1280, 720, 640, 720)),
            (4, r(1920, 0, 640, 1440)),
        ];
        let go = |tiles: &[(usize, Rect)], id: usize, d: &str| {
            nearest(tiles[id - 1].1, d, tiles.iter().copied())
        };
        assert_eq!(go(&columns, 1, "right"), Some(2));
        assert_eq!(go(&columns, 3, "right"), Some(4));
        assert_eq!(go(&columns, 4, "left"), Some(2));
        // A full row touches both side edges, so windows below it are not beside it.
        let rows = [
            (1, r(0, 0, 1000, 300)),
            (2, r(0, 300, 200, 700)),
            (3, r(200, 300, 800, 700)),
        ];
        assert_eq!(go(&rows, 1, "left"), None);
        assert_eq!(go(&rows, 1, "right"), None);
        assert_eq!(go(&rows, 1, "down"), Some(3));
        assert_eq!(go(&rows, 2, "up"), Some(1));
        // Overlapping and contained floating windows stay reachable by their centers.
        let floating = [
            (1, r(0, 0, 1000, 1000)),
            (2, r(100, 100, 200, 200)),
            (3, r(150, 120, 200, 200)),
        ];
        assert_eq!(go(&floating, 1, "left"), Some(3));
        assert_eq!(go(&floating, 3, "left"), Some(2));
        assert_eq!(go(&floating, 2, "left"), None);
        assert_eq!(go(&floating, 2, "right"), Some(3));
    }
    #[test]
    fn cycling_wraps_and_starts_from_unlisted_windows() {
        let ids = [3, 5, 9];
        assert_eq!(cycle(&ids, 9, true), Some(3));
        assert_eq!(cycle(&ids, 3, false), Some(9));
        assert_eq!(cycle(&ids, 5, true), Some(9));
        assert_eq!(cycle(&ids, 4, true), Some(3));
        assert_eq!(cycle(&[], 4, true), None);
        assert_eq!(cycle(&[8], 8, false), Some(8));
    }
    #[test]
    fn swapping_keeps_slots_and_moving_changes_the_tree() {
        let mut t = nested();
        let before = tiles(&mut t);
        t.swap(1, 4);
        assert_eq!(tile(&mut t, 4), before[0].1);
        assert_eq!(tile(&mut t, 1), before[3].1);
        assert_eq!(tile(&mut t, 2), before[1].1);
        // The remaining tiles close the gap and the target shares its slot.
        let mut t = nested();
        t.shift(4, 1, "left", AREA, 0.5, GAP);
        assert_eq!(tile(&mut t, 3).w, 500);
        let (moved, target) = (tile(&mut t, 4), tile(&mut t, 1));
        assert!(moved.y < target.y && moved.x == target.x);
        let mut t = nested();
        t.shift(1, 2, "right", AREA, 0.5, GAP);
        let (moved, target) = (tile(&mut t, 1), tile(&mut t, 2));
        assert!(moved.x > target.x && moved.y == target.y);
        for id in 1..=4 {
            for other in (1..=4).filter(|o| *o != id) {
                for d in ["left", "right", "up", "down"] {
                    let mut t = nested();
                    t.shift(id, other, d, AREA, 0.5, GAP);
                    let all = tiles(&mut t);
                    assert_eq!(all.len(), 4);
                    for (i, a) in &all {
                        assert!(all.iter().all(|(j, b)| i == j || a.overlap(*b) == 0))
                    }
                }
            }
        }
    }
    #[test]
    fn edges_shrink_with_negative_distances() {
        for (id, edge, side) in [
            (1, "right", "width"),
            (2, "left", "width"),
            (2, "down", "height"),
            (3, "up", "height"),
            (3, "right", "width"),
            (4, "left", "width"),
        ] {
            let mut t = nested();
            let before = size(&mut t, id, side);
            assert!(change(&mut t, id, AREA, GAP, edge, -40), "{id} {edge}");
            assert_eq!(size(&mut t, id, side), before - 40, "{id} {edge}");
            assert!(change(&mut t, id, AREA, GAP, edge, 40));
            assert_eq!(tiles(&mut t), tiles(&mut nested()));
        }
        let mut t = nested();
        for (id, edge) in [(1, "left"), (1, "up"), (1, "down"), (2, "up"), (4, "right")] {
            assert_eq!(t.resize(id, AREA, GAP, edge, 40, &free), None)
        }
        assert_eq!(t.resize(9, AREA, GAP, "width", 40, &free), None);
    }
    #[test]
    fn width_and_height_use_either_side_of_a_split() {
        for (id, side) in [
            (1, "width"),
            (2, "width"),
            (3, "width"),
            (4, "width"),
            (2, "height"),
            (3, "height"),
            (4, "height"),
        ] {
            for delta in [50, -50] {
                let mut t = nested();
                let before = size(&mut t, id, side);
                assert_eq!(t.resize(id, AREA, GAP, side, delta, &free), Some(true));
                assert_eq!(size(&mut t, id, side), before + delta, "{id} {side}");
                let all = tiles(&mut t);
                assert!(all.iter().all(|(_, r)| r.x >= AREA.x && r.x + r.w <= 0));
                for (i, a) in &all {
                    assert!(all.iter().all(|(j, b)| i == j || a.overlap(*b) == 0))
                }
            }
        }
        assert_eq!(nested().resize(1, AREA, GAP, "height", 50, &free), None);
        // Window 3 changes its own split. The outer one stays.
        let mut t = nested();
        t.resize(3, AREA, GAP, "width", 50, &free);
        assert_eq!(tile(&mut t, 1).w, 500);
    }
    #[test]
    fn repeated_resizing_stops_at_minimum_sizes() {
        let min = |id: usize| [(180, 100), (200, 150), (120, 130), (90, 260)][id - 1];
        for id in 1..=4 {
            for side in ["width", "height"] {
                for delta in [50, -50, 7, -7] {
                    let mut t = nested();
                    if t.resize(id, AREA, GAP, side, delta, &min).is_none() {
                        continue;
                    }
                    let mut last = size(&mut t, id, side);
                    for _ in 0..200 {
                        let moved = t.resize(id, AREA, GAP, side, delta, &min).unwrap();
                        let now = size(&mut t, id, side);
                        assert_eq!(moved, now != last, "{id} {side} {delta}");
                        assert!((now - last) * delta >= 0);
                        assert!((now - last).abs() <= delta.abs());
                        last = now;
                        for (i, r) in tiles(&mut t) {
                            assert!(r.w >= min(i).0 && r.h >= min(i).1, "{i} {r:?}")
                        }
                    }
                    assert_eq!(t.resize(id, AREA, GAP, side, delta, &min), Some(false));
                    // One step back from the limit is exact, so no input is lost.
                    assert_eq!(t.resize(id, AREA, GAP, side, -delta, &min), Some(true));
                    assert_eq!(size(&mut t, id, side), last - delta);
                }
            }
        }
        // The neighbors together leave no space.
        let mut t = nested();
        let tight = |_| (600, 600);
        for delta in [50, -50] {
            assert_eq!(t.resize(1, AREA, GAP, "width", delta, &tight), Some(false))
        }
        assert_eq!(tiles(&mut t), tiles(&mut nested()));
    }
    #[test]
    fn only_the_same_arrangement_can_be_restored() {
        let mut t = nested();
        t.resize(2, AREA, GAP, "width", 90, &free);
        assert!(t.matches(&nested()));
        t.swap(1, 2);
        assert!(!t.matches(&nested()));
        let mut t = nested();
        t.remove(4);
        assert!(!t.matches(&nested()) && !t.matches(&Tree::default()));
    }
    #[test]
    fn rapid_input_reaches_the_same_layout_as_one_step() {
        let (mut many, mut one) = (nested(), nested());
        for _ in 0..40 {
            many.resize(2, AREA, GAP, "width", 5, &free);
            many.resize(2, AREA, GAP, "height", -5, &free);
        }
        one.resize(2, AREA, GAP, "width", 200, &free);
        one.resize(2, AREA, GAP, "height", -200, &free);
        assert_eq!(tiles(&mut many), tiles(&mut one));
    }
    #[test]
    fn dragged_edges_are_told_apart_from_moves() {
        let r = Rect {
            x: -500,
            y: 100,
            w: 400,
            h: 300,
        };
        let pull = |side, d| r.pull(side, d, (0, 0));
        assert_eq!(r.resized(pull("left", (-30, 9))), ["left"]);
        assert_eq!(r.resized(pull("right", (30, 9))), ["right"]);
        assert_eq!(r.resized(pull("up", (9, 30))), ["up"]);
        let corner = pull("right", (30, 40)).pull("down", (30, 40), (0, 0));
        assert_eq!(r.resized(corner), ["right", "down"]);
        assert_eq!((corner.w, corner.h), (430, 340));
        assert!(r.resized(r).is_empty(), "canceled");
        assert!(r.resized(Rect { x: -400, ..r }).is_empty(), "moved");
        // Moving to a display with another scale also changes the size.
        let scaled = Rect {
            x: 100,
            y: 160,
            w: 600,
            h: 450,
        };
        assert!(r.resized(scaled).is_empty());
        assert_eq!(r.outward(corner, "right"), 30);
        assert_eq!(r.outward(pull("left", (-30, 0)), "left"), 30);
        assert_eq!(r.outward(pull("up", (0, 25)), "up"), -25);
    }
    #[test]
    fn floating_windows_resize_inside_the_work_area() {
        let work = Rect {
            x: -1000,
            y: 0,
            w: 1000,
            h: 800,
        };
        let r = Rect {
            x: -330,
            y: 100,
            w: 300,
            h: 200,
        };
        let min = (150, 100);
        let grown = r.adjust("width", 50, min, work);
        assert_eq!((grown.x, grown.w), (-350, 350));
        assert_eq!(r.adjust("left", 50, min, work).x, -380);
        assert_eq!(r.adjust("height", -50, min, work).h, 150);
        let repeat = |side, delta| (0..90).fold(r, |r, _| r.adjust(side, delta, min, work));
        assert_eq!(repeat("width", 50).w, 1000);
        assert_eq!(repeat("height", 50).h, 800);
        assert_eq!(repeat("width", -50), Rect { w: 150, ..r });
        assert_eq!(repeat("height", -50), Rect { h: 100, ..r });
        // A window across two displays is not pulled into one of them.
        let across = Rect { x: -100, ..r };
        assert_eq!(
            across.adjust("width", 50, min, work),
            Rect { w: 350, ..across }
        );
    }
    #[test]
    fn free_resizing_keeps_the_opposite_edge_at_the_minimum() {
        let r = Rect {
            x: 100,
            y: 100,
            w: 400,
            h: 300,
        };
        let small = r.pull("left", (900, 0), (150, 120));
        assert_eq!((small.x, small.w), (350, 150));
        let small = r.pull("down", (0, -900), (150, 120));
        assert_eq!((small.y, small.h), (100, 120));
        // A window that is already smaller than the reported minimum does not jump.
        assert_eq!(r.stretch("right", -10, (900, 900)), r);
        assert_eq!(r.grip((101, 101)), ["left", "up"]);
        assert_eq!(r.grip((450, 390)), ["right", "down"]);
        assert!(r.contains((100, 100)) && !r.contains((500, 100)));
    }
}
