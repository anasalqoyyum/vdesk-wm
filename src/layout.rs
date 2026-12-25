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
    fn change(&mut self, id: usize, r: Rect, g: i32, dir: &str, delta: i32) -> bool {
        let Self::Split {
            horizontal,
            ratio,
            children,
        } = self
        else {
            return false;
        };
        let i = usize::from(!children[0].has(id));
        let (a, b) = r.split(*horizontal, *ratio, g);
        if children[i].change(id, [a, b][i], g, dir, delta) {
            return true;
        }
        if dir.is_empty() {
            *horizontal = !*horizontal;
            return true;
        }
        if *horizontal != matches!(dir, "left" | "right")
            || (i == 0) != matches!(dir, "right" | "down")
        {
            return false;
        }
        let size = if *horizontal { r.w } else { r.h };
        *ratio = (*ratio + (if i == 0 { delta } else { -delta }) as f32 / (size - g).max(1) as f32)
            .clamp(0.05, 0.95);
        true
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
    pub fn change(&mut self, id: usize, r: Rect, g: i32, d: &str, delta: i32) -> bool {
        self.0
            .as_mut()
            .is_some_and(|n| n.has(id) && n.change(id, r, g, d, delta))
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
    assert!(t.change(2, r, 10, "down", 40));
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
    assert!(!tree.change(1, tall, 0, "up", 20));
    assert!(tree.change(1, tall, 0, "down", 20));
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
    assert!(t.change(3, r, 0, "left", 100));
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
