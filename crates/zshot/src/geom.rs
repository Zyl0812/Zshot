//! Points and rectangles in physical pixels, and the geometry of dragging a selection.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Self) -> f32 {
        (self.x - other.x).hypot(self.y - other.y)
    }

    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// The rectangle spanned by two opposite corners, in any order.
    pub fn from_corners(a: Point, b: Point) -> Self {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Self::new(x, y, a.x.max(b.x) - x, a.y.max(b.y) - y)
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }

    pub fn center(self) -> Point {
        Point::new(self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub fn contains(self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.right() && p.y < self.bottom()
    }

    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// Moves every edge inwards by `d`.
    pub fn inset(self, d: f32) -> Self {
        Self::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }

    /// A `w` x `h` rectangle in the middle of this one.
    pub fn centered(self, w: f32, h: f32) -> Self {
        Self::new(
            self.x + (self.w - w) * 0.5,
            self.y + (self.h - h) * 0.5,
            w,
            h,
        )
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl IRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self::new(left, top, right - left, bottom - top)
    }

    pub fn right(self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn contains(self, other: Self) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    pub fn union(self, other: Self) -> Self {
        Self::from_edges(
            self.x.min(other.x),
            self.y.min(other.y),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }

    pub fn overlap_area(self, other: Self) -> i64 {
        let w = self.right().min(other.right()) - self.x.max(other.x);
        let h = self.bottom().min(other.bottom()) - self.y.max(other.y);
        i64::from(w.max(0)) * i64::from(h.max(0))
    }
}

impl From<IRect> for Rect {
    fn from(r: IRect) -> Self {
        Self::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32)
    }
}

/// `x.clamp(lo, hi)`, except that `lo` wins instead of panicking when the range is empty.
pub fn clamp(x: f32, lo: f32, hi: f32) -> f32 {
    x.min(hi).max(lo)
}

/// A resize handle of the selection: which horizontal and vertical edge it drags.
/// -1 is the left / top edge, 1 the right / bottom one, 0 neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle {
    pub horizontal: i8,
    pub vertical: i8,
}

impl Handle {
    /// Corners come first: they win where handles overlap.
    pub const ALL: [Self; 8] = [
        Self::new(-1, -1),
        Self::new(1, -1),
        Self::new(-1, 1),
        Self::new(1, 1),
        Self::new(0, -1),
        Self::new(0, 1),
        Self::new(-1, 0),
        Self::new(1, 0),
    ];

    pub const fn new(horizontal: i8, vertical: i8) -> Self {
        Self {
            horizontal,
            vertical,
        }
    }

    /// Where the handle sits on `selection`.
    pub fn position(self, selection: Rect) -> Point {
        let center = selection.center();
        let along = |side: i8, half: f32| f32::from(side) * half;
        center.offset(
            along(self.horizontal, selection.w * 0.5),
            along(self.vertical, selection.h * 0.5),
        )
    }

    /// Drags the handle to `pointer`, keeping the selection inside `bounds` and at least
    /// `min_size` wide and high.
    pub fn resize(self, selection: Rect, pointer: Point, bounds: Rect, min_size: f32) -> Rect {
        let (mut left, mut right) = (selection.x, selection.right());
        let (mut top, mut bottom) = (selection.y, selection.bottom());
        match self.horizontal {
            -1 => left = clamp(pointer.x, bounds.x, right - min_size),
            1 => right = clamp(pointer.x, left + min_size, bounds.right()),
            _ => {}
        }
        match self.vertical {
            -1 => top = clamp(pointer.y, bounds.y, bottom - min_size),
            1 => bottom = clamp(pointer.y, top + min_size, bounds.bottom()),
            _ => {}
        }
        Rect::new(left, top, right - left, bottom - top)
    }
}

/// What a press on or near a selection grabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Outside,
    Inside,
    Handle(Handle),
}

/// Handles are squares of `handle_size` around their position.
pub fn hit_test(selection: Rect, pointer: Point, handle_size: f32) -> Hit {
    let grabbed = Handle::ALL.into_iter().find(|handle| {
        let at = handle.position(selection);
        let half = handle_size * 0.5;
        Rect::new(at.x - half, at.y - half, handle_size, handle_size).contains(pointer)
    });
    match grabbed {
        Some(handle) => Hit::Handle(handle),
        None if selection.contains(pointer) => Hit::Inside,
        None => Hit::Outside,
    }
}

/// Moves `selection` without letting it leave `bounds`.
pub fn move_rect(selection: Rect, dx: f32, dy: f32, bounds: Rect) -> Rect {
    Rect {
        x: clamp(selection.x + dx, bounds.x, bounds.right() - selection.w),
        y: clamp(selection.y + dy, bounds.y, bounds.bottom() - selection.h),
        ..selection
    }
}

/// The pixels of a `width` x `height` image that `selection` covers. A dragged selection
/// includes the pixel under the pointer, so it is one pixel larger than the distance dragged.
pub fn covered_pixels(selection: Rect, dragged: bool, width: i32, height: i32) -> IRect {
    let span = |start: f32, len: f32, limit: i32| {
        let (from, to) = (start.round() as i32, (start + len).round() as i32);
        let from_clamped = from.max(0);
        let len = (to - from + i32::from(dragged)).min(limit - from_clamped);
        (from_clamped, len.max(0))
    };
    let (x, w) = span(selection.x, selection.w, width);
    let (y, h) = span(selection.y, selection.h, height);
    IRect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_corners_and_containment() {
        let r = Rect::from_corners(Point::new(50.0, 60.0), Point::new(10.0, 20.0));
        assert_eq!(r, Rect::new(10.0, 20.0, 40.0, 40.0));
        assert!(r.contains(Point::new(10.0, 20.0)));
        assert!(!r.contains(Point::new(50.0, 20.0)));
        assert_eq!(r.centered(10.0, 20.0), Rect::new(25.0, 30.0, 10.0, 20.0));
    }

    #[test]
    fn irect_overlap_and_union() {
        let a = IRect::from_edges(0, 0, 100, 100);
        let b = IRect::from_edges(50, 50, 150, 120);
        assert_eq!(a.overlap_area(b), 2500);
        assert_eq!(a.overlap_area(b.offset(100, 100)), 0);
        assert_eq!(a.union(b), IRect::from_edges(0, 0, 150, 120));
        assert!(a.contains(IRect::new(10, 10, 90, 90)) && !a.contains(b));
    }

    #[test]
    fn handles_win_over_the_interior() {
        let r = Rect::new(10.0, 20.0, 100.0, 80.0);
        let hit = |x, y| hit_test(r, Point::new(x, y), 8.0);
        let handle = |h, v| Hit::Handle(Handle::new(h, v));
        assert_eq!(hit(10.0, 20.0), handle(-1, -1));
        assert_eq!(hit(110.0, 20.0), handle(1, -1));
        assert_eq!(hit(10.0, 100.0), handle(-1, 1));
        assert_eq!(hit(110.0, 100.0), handle(1, 1));
        assert_eq!(hit(60.0, 20.0), handle(0, -1));
        assert_eq!(hit(60.0, 100.0), handle(0, 1));
        assert_eq!(hit(10.0, 60.0), handle(-1, 0));
        assert_eq!(hit(110.0, 60.0), handle(1, 0));
        assert_eq!(hit(50.0, 50.0), Hit::Inside);
        assert_eq!(hit(0.0, 0.0), Hit::Outside);
    }

    #[test]
    fn moving_stops_at_the_bounds() {
        let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
        let moved = move_rect(Rect::new(10.0, 10.0, 20.0, 20.0), 1000.0, -1000.0, bounds);
        assert_eq!(moved, Rect::new(80.0, 0.0, 20.0, 20.0));
    }

    #[test]
    fn resizing_respects_minimum_size_and_bounds() {
        let r = Rect::new(10.0, 10.0, 40.0, 40.0);
        let bounds = Rect::new(0.0, 0.0, 200.0, 200.0);
        let narrow = Handle::new(1, 0).resize(r, Point::new(12.0, 30.0), bounds, 8.0);
        assert_eq!(narrow, Rect::new(10.0, 10.0, 8.0, 40.0));
        let corner = Handle::new(-1, -1).resize(r, Point::new(-50.0, -50.0), bounds, 8.0);
        assert_eq!(corner, Rect::new(0.0, 0.0, 50.0, 50.0));
    }

    #[test]
    fn dragged_selections_include_the_last_pixel() {
        let r = Rect::new(4.0, 6.0, 8.0, 10.0);
        assert_eq!(covered_pixels(r, true, 200, 200), IRect::new(4, 6, 9, 11));
        assert_eq!(covered_pixels(r, false, 200, 200), IRect::new(4, 6, 8, 10));
        assert_eq!(covered_pixels(r, true, 10, 10), IRect::new(4, 6, 6, 4));
        let beyond = Rect::new(300.0, 0.0, 5.0, 5.0);
        assert!(covered_pixels(beyond, true, 200, 200).is_empty());
    }
}
