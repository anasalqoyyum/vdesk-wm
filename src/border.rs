use crate::layout::Rect;

/// Border around a window frame, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ring {
    frame: Rect,
    width: i32,
    radius: i32,
}
/// Signed distance from the edge of a rounded rectangle, negative inside.
fn distance(r: Rect, radius: i32, x: f32, y: f32) -> f32 {
    let radius = radius as f32;
    let axis = |p: f32, start: i32, size: i32| {
        let half = size as f32 / 2.;
        (p - start as f32 - half).abs() - half + radius
    };
    let (dx, dy) = (axis(x, r.x, r.w), axis(y, r.y, r.h));
    let (ox, oy) = (dx.max(0.), dy.max(0.));
    (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.) - radius
}
impl Ring {
    /// `width` and `corner` are in DIP.
    pub fn new(frame: Rect, width: i32, corner: i32, dpi: i32) -> Self {
        let pixels = |dip| (dip * dpi + 48) / 96;
        Self {
            frame,
            width: pixels(width).max(1),
            radius: pixels(corner).min(frame.w.min(frame.h) / 2),
        }
    }
    pub fn radius(&self) -> i32 {
        self.radius
    }
    /// Top, bottom, left and right parts on the screen. The top and bottom contain the corners.
    pub fn strips(&self) -> [Rect; 4] {
        let Rect { x, y, w, h } = self.frame.inset(-self.width);
        let cap = self.width + self.radius;
        let side = Rect {
            x,
            y: y + cap,
            w: self.width,
            h: h - 2 * cap,
        };
        [
            Rect { x, y, w, h: cap },
            Rect {
                x,
                y: y + h - cap,
                w,
                h: cap,
            },
            side,
            Rect {
                x: x + w - self.width,
                ..side
            },
        ]
    }
    /// Share of a screen pixel covered by the border.
    fn coverage(&self, x: i32, y: i32) -> f32 {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let inside = |r, radius| (0.5 - distance(r, radius, x, y)).clamp(0., 1.);
        // A square window gets a square outer edge as well.
        let outer = if self.radius == 0 {
            0
        } else {
            self.radius + self.width
        };
        inside(self.frame.inset(-self.width), outer) - inside(self.frame, self.radius)
    }
    /// Writes premultiplied BGRA for one strip. `stride` is the row length of `pixels`.
    pub fn paint(&self, strip: Rect, color: u32, stride: usize, pixels: &mut [u32]) {
        for (y, row) in pixels.chunks_mut(stride).take(strip.h as usize).enumerate() {
            for (x, pixel) in row[..strip.w as usize].iter_mut().enumerate() {
                let alpha =
                    (self.coverage(strip.x + x as i32, strip.y + y as i32) * 255.).round() as u32;
                let channel = |shift: u32| (((color >> shift & 255) * alpha + 127) / 255) << shift;
                *pixel = alpha << 24 | channel(16) | channel(8) | channel(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    const FRAME: Rect = Rect {
        x: -1037,
        y: 211,
        w: 301,
        h: 200,
    };
    /// Paints the strips the way the overlay windows show them and returns the whole outer area.
    fn compose(ring: Ring, color: u32) -> (usize, Vec<u32>) {
        let outer = ring.frame.inset(-ring.width);
        let mut image = vec![0; (outer.w * outer.h) as usize];
        let mut painted = vec![false; image.len()];
        for s in ring.strips() {
            let stride = s.w as usize + 3;
            let mut pixels = vec![0xDEAD_BEEF; stride * (s.h as usize + 2)];
            ring.paint(s, color, stride, &mut pixels);
            for y in 0..s.h {
                for x in 0..s.w {
                    let at = ((s.y - outer.y + y) * outer.w + s.x - outer.x + x) as usize;
                    assert!(!painted[at], "strips overlap");
                    painted[at] = true;
                    image[at] = pixels[y as usize * stride + x as usize];
                }
            }
        }
        for (i, painted) in painted.iter().enumerate() {
            let (x, y) = (i as i32 % outer.w, i as i32 / outer.w);
            assert!(
                *painted || ring.coverage(outer.x + x, outer.y + y) == 0.,
                "strips miss part of the border"
            );
        }
        (outer.w as usize, image)
    }
    fn alpha(p: u32) -> u32 {
        p >> 24
    }

    #[test]
    fn scales_with_dpi_and_surrounds_the_frame() {
        for (dip, corner, dpi, width, radius) in [
            (2, 8, 96, 2, 8),
            (2, 8, 120, 3, 10),
            (2, 4, 144, 3, 6),
            (1, 8, 168, 2, 14),
            (2, 0, 192, 4, 0),
        ] {
            let ring = Ring::new(FRAME, dip, corner, dpi);
            assert_eq!((ring.width, ring.radius), (width, radius));
            let [top, bottom, left, right] = ring.strips();
            assert_eq!((top.x, top.y), (FRAME.x - width, FRAME.y - width));
            assert_eq!(bottom.y + bottom.h, FRAME.y + FRAME.h + width);
            assert_eq!(left.x + left.w, FRAME.x);
            assert_eq!(right.x, FRAME.x + FRAME.w);
            assert_eq!((left.y, left.y + left.h), (top.y + top.h, bottom.y));
        }
        let tiny = Rect {
            w: 9,
            h: 6,
            ..FRAME
        };
        let ring = Ring::new(tiny, 2, 8, 96);
        assert_eq!(ring.radius, 3);
        assert!(ring.strips().iter().all(|s| s.h >= 0));
        compose(ring, 0);
    }
    #[test]
    fn corners_are_antialiased_on_both_contours() {
        for (dip, corner, dpi) in [
            (2, 8, 96),
            (2, 4, 96),
            (2, 8, 144),
            (16, 8, 192),
            (1, 8, 96),
        ] {
            let ring = Ring::new(FRAME, dip, corner, dpi);
            let (w, image) = compose(ring, 0xFFFFFF);
            let (g, r) = (ring.width as usize, ring.radius as usize);
            let at = |x: usize, y: usize| alpha(image[y * w + x]);

            assert_eq!(at(0, 0), 0);
            assert_eq!(at(g + r, g + r), 0);
            let partial = |row: &[u32]| row.iter().any(|a| (1..255).contains(a));
            // The first row crosses only the outer contour.
            let ramp: Vec<_> = (0..=g + r).map(|x| at(x, 0)).collect();
            assert!(ramp.is_sorted() && partial(&ramp), "{ramp:?}");
            // The first row of the frame crosses the outer contour, then the inner one.
            let row: Vec<_> = (0..=g + r).map(|x| at(x, g)).collect();
            let peak = (0..row.len()).max_by_key(|&x| row[x]).unwrap();
            assert!(row[..=peak].is_sorted(), "{row:?}");
            let inner = &row[peak..];
            assert!(inner.iter().rev().is_sorted() && partial(inner), "{row:?}");

            // The partial pixels add up to the exact area between the two arcs.
            let size = g + r;
            let total: u32 = (0..size * size).map(|i| at(i % size, i / size)).sum();
            let exact = PI / 4. * ((size * size - r * r) as f32);
            assert!(
                (total as f32 / 255. - exact).abs() < exact * 0.02,
                "{total} {exact}"
            );

            let h = image.len() / w;
            for y in 0..h {
                for x in 0..w {
                    assert_eq!(at(x, y), at(w - 1 - x, y));
                    assert_eq!(at(x, y), at(x, h - 1 - y));
                }
            }
        }
    }
    #[test]
    fn straight_and_square_edges_stay_sharp() {
        for corner in [0, 4, 8] {
            let ring = Ring::new(FRAME, 2, corner, 120);
            let (w, image) = compose(ring, 0x7AA2F7);
            let (h, g) = (image.len() / w, ring.width as usize);
            let cap = if corner == 0 {
                0
            } else {
                g + ring.radius as usize
            };
            for (i, pixel) in image.iter().enumerate() {
                let (x, y) = (i % w, i / w);
                let (dx, dy) = (x.min(w - 1 - x), y.min(h - 1 - y));
                if dx >= cap || dy >= cap {
                    let expected = if dx.min(dy) < g { 0xFF7A_A2F7 } else { 0 };
                    assert_eq!(*pixel, expected, "{x} {y}");
                }
            }
        }
    }
    #[test]
    fn partial_pixels_are_premultiplied() {
        let ring = Ring::new(FRAME, 2, 8, 96);
        let (_, image) = compose(ring, 0xFF8000);
        assert!(image.iter().any(|p| (1..255).contains(&alpha(*p))));
        for p in image {
            assert_eq!(p >> 16 & 255, alpha(p));
            assert_eq!(p >> 8 & 255, (128 * alpha(p) + 127) / 255);
            assert_eq!(p & 255, 0);
        }
    }
}
