// SPDX-License-Identifier: AGPL-3.0-only
//! Plane geometry in CSS pixels: points, rectangles, distances and clipping.
//!
//! Pixel coordinates are relative to the plot's top-left corner, `x` to the
//! right and `y` down. These helpers are display math (`f64`), never prices.

/// A point in CSS pixels relative to the plot's top-left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    /// Horizontal offset from the left edge.
    pub x: f64,
    /// Vertical offset from the top edge.
    pub y: f64,
}

impl Point {
    /// Returns the point at `x`, `y`.
    pub const fn new(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    /// Returns the Euclidean distance from `self` to `other`.
    pub fn distance(self, other: Point) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }

    /// Returns `self` moved by `dx`, `dy`.
    pub fn offset(self, dx: f64, dy: f64) -> Point {
        Point::new(self.x + dx, self.y + dy)
    }

    /// Returns the point `t` of the way from `self` to `other` (0 is `self`,
    /// 1 is `other`; values outside extrapolate).
    pub fn lerp(self, other: Point, t: f64) -> Point {
        Point::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }

    /// Returns the midpoint of `self` and `other`.
    pub fn midpoint(self, other: Point) -> Point {
        self.lerp(other, 0.5)
    }

    /// Returns whether both coordinates are finite.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// An axis-aligned rectangle in CSS pixels; `left <= right`, `top <= bottom`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub left: f64,
    /// Top edge.
    pub top: f64,
    /// Right edge.
    pub right: f64,
    /// Bottom edge.
    pub bottom: f64,
}

impl Rect {
    /// Returns the rectangle spanned by the corners `a` and `b` in any order.
    pub fn from_corners(a: Point, b: Point) -> Rect {
        Rect {
            left: a.x.min(b.x),
            top: a.y.min(b.y),
            right: a.x.max(b.x),
            bottom: a.y.max(b.y),
        }
    }

    /// Returns the rectangle from the origin to `width` by `height`.
    pub fn sized(width: f64, height: f64) -> Rect {
        Rect {
            left: 0.0,
            top: 0.0,
            right: width,
            bottom: height,
        }
    }

    /// Returns whether `p` is inside or on the edge of `self`.
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.left && p.x <= self.right && p.y >= self.top && p.y <= self.bottom
    }

    /// Returns `self` grown by `margin` on every side.
    pub fn expand(&self, margin: f64) -> Rect {
        Rect {
            left: self.left - margin,
            top: self.top - margin,
            right: self.right + margin,
            bottom: self.bottom + margin,
        }
    }

    /// Returns the center of `self`.
    pub fn center(&self) -> Point {
        Point::new(
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }

    /// Returns the four corners of `self`, clockwise from the top-left.
    pub fn corners(&self) -> [Point; 4] {
        [
            Point::new(self.left, self.top),
            Point::new(self.right, self.top),
            Point::new(self.right, self.bottom),
            Point::new(self.left, self.bottom),
        ]
    }
}

/// Returns the distance from `p` to the segment `a`–`b` (to `a` when the
/// segment is a point).
pub fn distance_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length2 = dx * dx + dy * dy;
    if length2 < 1e-12 {
        return p.distance(a);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / length2).clamp(0.0, 1.0);
    p.distance(a.lerp(b, t))
}

/// Returns the distance from `p` to the polyline through `points` (infinity
/// for no points, the distance to the point for one).
pub fn distance_to_polyline(p: Point, points: &[Point], closed: bool) -> f64 {
    match points {
        [] => f64::INFINITY,
        [only] => p.distance(*only),
        _ => {
            let open = points
                .windows(2)
                .map(|pair| distance_to_segment(p, pair[0], pair[1]))
                .fold(f64::INFINITY, f64::min);
            if closed {
                let (first, last) = (points[0], points[points.len() - 1]);
                open.min(distance_to_segment(p, last, first))
            } else {
                open
            }
        }
    }
}

/// Returns whether `p` is inside the polygon `polygon` (even-odd rule).
pub fn point_in_polygon(p: Point, polygon: &[Point]) -> bool {
    let mut inside = false;
    let n = polygon.len();
    for i in 0..n {
        let (a, b) = (polygon[i], polygon[(i + n - 1) % n]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    inside
}

/// Returns the segment of the line through `a` and `b` that is drawn: from
/// `a` to `b`, extended past `a` when `back` and past `b` when `forward`
/// until it leaves `bounds` (plus a 10 px margin). A degenerate line (`a`
/// equals `b`) is returned as is.
pub fn extend_line(a: Point, b: Point, back: bool, forward: bool, bounds: Rect) -> (Point, Point) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    if dx.abs() < 1e-9 && dy.abs() < 1e-9 {
        return (a, b);
    }
    let reach = bounds.expand(10.0);
    // The largest parameter t >= 0 such that p + t * d stays inside `reach`.
    let exit = |p: Point, dx: f64, dy: f64| {
        let tx = if dx > 0.0 {
            (reach.right - p.x) / dx
        } else if dx < 0.0 {
            (reach.left - p.x) / dx
        } else {
            f64::INFINITY
        };
        let ty = if dy > 0.0 {
            (reach.bottom - p.y) / dy
        } else if dy < 0.0 {
            (reach.top - p.y) / dy
        } else {
            f64::INFINITY
        };
        tx.min(ty).max(0.0)
    };
    let end = if forward {
        let t = exit(b, dx, dy);
        b.offset(dx * t, dy * t)
    } else {
        b
    };
    let start = if back {
        let t = exit(a, -dx, -dy);
        a.offset(-dx * t, -dy * t)
    } else {
        a
    };
    (start, end)
}

/// Returns the normalized distance of `p` from the axis-aligned ellipse at
/// `center` with radii `rx`, `ry`: below 1 inside, 1 on the outline.
pub fn ellipse_ratio(p: Point, center: Point, rx: f64, ry: f64) -> f64 {
    let (nx, ny) = (
        (p.x - center.x) / rx.max(1e-9),
        (p.y - center.y) / ry.max(1e-9),
    );
    (nx * nx + ny * ny).sqrt()
}

/// Returns the approximate pixel distance from `p` to the outline of the
/// axis-aligned ellipse at `center` with radii `rx`, `ry` (exact on the
/// axes, within a few percent elsewhere).
pub fn distance_to_ellipse(p: Point, center: Point, rx: f64, ry: f64) -> f64 {
    let ratio = ellipse_ratio(p, center, rx, ry);
    if ratio < 1e-12 {
        return rx.min(ry);
    }
    // The outline point on the ray from the center through `p`.
    let on = center.lerp(p, 1.0 / ratio);
    p.distance(on)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The distance to a segment is perpendicular inside it and to the
    /// nearest end outside it.
    #[test]
    fn segment_distance() {
        let (a, b) = (Point::new(0.0, 0.0), Point::new(10.0, 0.0));
        assert_eq!(distance_to_segment(Point::new(5.0, 3.0), a, b), 3.0);
        assert_eq!(distance_to_segment(Point::new(13.0, 4.0), a, b), 5.0);
        assert_eq!(distance_to_segment(Point::new(3.0, 4.0), a, a), 5.0);
    }

    /// The even-odd test finds points inside a concave polygon.
    #[test]
    fn polygon_containment() {
        let l = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(10.0, 4.0),
            Point::new(4.0, 4.0),
            Point::new(4.0, 10.0),
            Point::new(0.0, 10.0),
        ];
        assert!(point_in_polygon(Point::new(2.0, 8.0), &l));
        assert!(!point_in_polygon(Point::new(8.0, 8.0), &l));
    }

    /// Extending a line reaches the bounds in the asked directions only.
    #[test]
    fn line_extension() {
        let bounds = Rect::sized(100.0, 100.0);
        let (a, b) = (Point::new(20.0, 50.0), Point::new(40.0, 50.0));
        assert_eq!(extend_line(a, b, false, false, bounds), (a, b));
        let (start, end) = extend_line(a, b, true, true, bounds);
        assert_eq!((start.x, end.x), (-10.0, 110.0));
        let (start, end) = extend_line(b, a, false, true, bounds);
        assert_eq!((start.x, end.x), (40.0, -10.0));
    }

    /// The ellipse distance is exact on the axes.
    #[test]
    fn ellipse_outline_distance() {
        let c = Point::new(0.0, 0.0);
        assert!((distance_to_ellipse(Point::new(12.0, 0.0), c, 10.0, 5.0) - 2.0).abs() < 1e-9);
        assert!((distance_to_ellipse(Point::new(0.0, 3.0), c, 10.0, 5.0) - 2.0).abs() < 1e-9);
        assert!(ellipse_ratio(Point::new(1.0, 1.0), c, 10.0, 5.0) < 1.0);
    }
}
