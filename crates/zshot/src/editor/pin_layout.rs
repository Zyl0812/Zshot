//! Geometry of pinned images: snapping to each other, zooming without drift, and merging a
//! group of pins into one image.

use crate::editor::document::Element;
use crate::editor::raster::Canvas;
use crate::geom::{IRect, Point, Rect, clamp};
use crate::image::Image;

const MAX_CANVAS_SIDE: u32 = 16384;
/// How close edges have to be to snap, and how far a snapped pin has to be pulled to let go.
const SNAP_ATTACH: i32 = 12;
const SNAP_DETACH: i32 = 20;
/// Pins that touch along less than this do not count as neighbours.
const MIN_SHARED_EDGE: i32 = 16;
/// A pin that covers more than half of itself with another one is stacked, not placed beside it.
const MAX_OVERLAP: f64 = 0.5;
const MIN_ZOOM: f64 = 0.05;
const MAX_ZOOM: f64 = 10.0;
/// Zoom factor of one notch of the wheel.
pub const ZOOM_STEP: f64 = 1.1;
/// Pins stay large enough to be grabbed.
const MIN_PIN_SIDE: f64 = 24.0;
/// Diameter of the round buttons and their distance to the edge, in logical pixels.
const BUTTON: f32 = 22.0;
const BUTTON_MARGIN: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    fn is_horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// A pin as seen by the snap search.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub id: u64,
    pub group: u64,
    pub rect: IRect,
}

/// The place where a dragged pin would stick to another one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snap {
    pub rect: IRect,
    pub target: u64,
    /// The side of the target that is touched.
    pub side: Side,
}

/// The offset that lines up the start or the end of two spans, if either is close enough.
fn align(start: i32, end: i32, target_start: i32, target_end: i32, tolerance: i32) -> i32 {
    [target_start - start, target_end - end]
        .into_iter()
        .find(|offset| offset.abs() <= tolerance)
        .unwrap_or(0)
}

/// Finds the outer edge of another pin that `moving` is about to touch, with the smallest
/// displacement. `snapped` is whether the pin already sticks somewhere: it then takes a longer
/// pull to come off again.
pub fn find_snap(moving: IRect, tiles: &[Tile], snapped: bool) -> Option<Snap> {
    let tolerance = if snapped { SNAP_DETACH } else { SNAP_ATTACH };
    let area = i64::from(moving.w) * i64::from(moving.h);
    let stacked = |t: &Tile| moving.overlap_area(t.rect) as f64 > area as f64 * MAX_OVERLAP;
    if moving.is_empty() || tiles.iter().any(stacked) {
        return None;
    }
    let candidates = tiles.iter().flat_map(|t| Side::ALL.map(|side| (t, side)));
    candidates
        .filter_map(|(target, side)| {
            let to = target.rect;
            let gap = match side {
                Side::Right => to.right() - moving.x,
                Side::Left => to.x - moving.right(),
                Side::Bottom => to.bottom() - moving.y,
                Side::Top => to.y - moving.bottom(),
            };
            if gap.abs() > tolerance {
                return None;
            }
            // Along the edge, corners line up when they are close.
            let (dx, dy) = if side.is_horizontal() {
                (
                    gap,
                    align(moving.y, moving.bottom(), to.y, to.bottom(), tolerance),
                )
            } else {
                (
                    align(moving.x, moving.right(), to.x, to.right(), tolerance),
                    gap,
                )
            };
            let rect = moving.offset(dx, dy);
            // An edge between two pins of a group is not an outer edge.
            let blocked = tiles
                .iter()
                .any(|t| t.group == target.group && rect.overlap_area(t.rect) > 0);
            let snap = Snap {
                rect,
                target: target.id,
                side,
            };
            (!blocked && are_adjacent(rect, to)).then_some((dx.abs() + dy.abs(), snap))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, snap)| snap)
}

/// Whether two pins touch along a long enough edge without overlapping.
pub fn are_adjacent(a: IRect, b: IRect) -> bool {
    let shared_v = a.bottom().min(b.bottom()) - a.y.max(b.y);
    let shared_h = a.right().min(b.right()) - a.x.max(b.x);
    let touch_h = a.right() == b.x || b.right() == a.x;
    let touch_v = a.bottom() == b.y || b.bottom() == a.y;
    (touch_h && shared_v >= MIN_SHARED_EDGE) || (touch_v && shared_h >= MIN_SHARED_EDGE)
}

/// Limits `zoom` for an image of the given size.
pub fn clamp_zoom(zoom: f64, width: u32, height: u32) -> f64 {
    let min = (MIN_PIN_SIDE / f64::from(width.min(height).max(1))).max(MIN_ZOOM);
    zoom.min(MAX_ZOOM).max(min)
}

/// Where a pin would be if windows had fractional positions. Zooming works on this, so that
/// rounding errors do not add up and neighbours keep touching.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PreciseRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl From<IRect> for PreciseRect {
    fn from(r: IRect) -> Self {
        Self::new(r.x.into(), r.y.into(), r.w.into(), r.h.into())
    }
}

impl PreciseRect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    fn right(self) -> f64 {
        self.x + self.w
    }

    fn bottom(self) -> f64 {
        self.y + self.h
    }

    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x + f64::from(dx),
            y: self.y + f64::from(dy),
            ..self
        }
    }

    /// Scales about a fixed point on the screen.
    pub fn scale_about(self, x: i32, y: i32, factor: f64) -> Self {
        let (x, y) = (f64::from(x), f64::from(y));
        Self {
            x: x + (self.x - x) * factor,
            y: y + (self.y - y) * factor,
            w: self.w * factor,
            h: self.h * factor,
        }
    }

    /// The window rectangle: every edge goes to the nearest pixel, so shared edges stay shared.
    pub fn rounded(self) -> IRect {
        // Unlike `round`, this treats both sides of zero alike and commutes with `offset`.
        let round = |v: f64| (v + 0.5).floor() as i32;
        let (left, top) = (round(self.x), round(self.y));
        let right = round(self.right()).max(left + 1);
        let bottom = round(self.bottom()).max(top + 1);
        IRect::from_edges(left, top, right, bottom)
    }

    /// Puts this pin exactly at `side` of `target`, with corners aligned where the windows'
    /// corners are.
    pub fn attach(self, target: Self, side: Side) -> Self {
        let (me, to) = (self.rounded(), target.rounded());
        let mut out = self;
        match side {
            Side::Right => out.x = target.right(),
            Side::Left => out.x = target.x - self.w,
            Side::Bottom => out.y = target.bottom(),
            Side::Top => out.y = target.y - self.h,
        }
        if side.is_horizontal() {
            if me.y == to.y {
                out.y = target.y;
            } else if me.bottom() == to.bottom() {
                out.y = target.bottom() - self.h;
            }
        } else if me.x == to.x {
            out.x = target.x;
        } else if me.right() == to.right() {
            out.x = target.right() - self.w;
        }
        out
    }
}

/// The pin of a group that shows the close button: the one nearest to the top right corner.
pub fn close_button_holder(group: impl Iterator<Item = (u64, IRect)> + Clone) -> Option<u64> {
    let bounds = group.clone().map(|(_, rect)| rect).reduce(IRect::union)?;
    group
        .min_by_key(|(id, rect)| (bounds.right() - rect.right() + rect.y - bounds.y, *id))
        .map(|(id, _)| id)
}

/// The close button in the top right corner of a window of the given width.
pub fn close_button(width: i32, scale: f32) -> Rect {
    let (size, margin) = (BUTTON * scale, BUTTON_MARGIN * scale);
    Rect::new(width as f32 - margin - size, margin, size, size)
}

/// The button that confirms sticking to `other`, in the middle of the shared edge and inside
/// the window `me`.
pub fn stitch_button(me: IRect, other: IRect, side: Side, scale: f32) -> Rect {
    let (size, margin) = (BUTTON * scale, BUTTON_MARGIN * scale);
    let far = |len: i32| len as f32 - margin - size;
    let middle = |start: i32, end: i32, origin: i32, len: i32| {
        let center = (start + end) as f32 / 2.0 - origin as f32;
        clamp(center - size / 2.0, margin, far(len))
    };
    let along_y = middle(
        me.y.max(other.y),
        me.bottom().min(other.bottom()),
        me.y,
        me.h,
    );
    let along_x = middle(me.x.max(other.x), me.right().min(other.right()), me.x, me.w);
    let at = match side {
        Side::Right => Point::new(margin, along_y),
        Side::Left => Point::new(far(me.w), along_y),
        Side::Bottom => Point::new(along_x, margin),
        Side::Top => Point::new(along_x, far(me.h)),
    };
    Rect::new(at.x, at.y, size, size)
}

/// A pin as a part of a merged image.
#[derive(Clone, Copy, Debug)]
pub struct TileImage<'a> {
    pub rect: PreciseRect,
    pub image: &'a Image,
    pub zoom: f64,
}

/// How a group of pins maps onto one image.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    /// Image pixels per screen pixel.
    scale: f64,
    x: f64,
    y: f64,
    width: u32,
    height: u32,
}

impl Layout {
    /// Pins with the same zoom are merged at their native resolution, others as they appear on
    /// the screen.
    fn new(tiles: &[TileImage]) -> Option<Self> {
        let zoom = tiles.first()?.zoom;
        let uniform = tiles.iter().all(|t| (t.zoom - zoom).abs() < 1e-3);
        let scale = if uniform { 1.0 / zoom } else { 1.0 };
        let fold = |f: fn(f64, f64) -> f64, edge: fn(PreciseRect) -> f64| {
            tiles
                .iter()
                .map(|t| edge(t.rect))
                .reduce(f)
                .unwrap_or_default()
        };
        let (x, y) = (fold(f64::min, |r| r.x), fold(f64::min, |r| r.y));
        let (right, bottom) = (
            fold(f64::max, |r| r.right()),
            fold(f64::max, |r| r.bottom()),
        );
        let layout = Self {
            scale,
            x,
            y,
            width: ((right - x) * scale).round().max(1.0) as u32,
            height: ((bottom - y) * scale).round().max(1.0) as u32,
        };
        (layout.width.max(layout.height) <= MAX_CANVAS_SIDE).then_some(layout)
    }

    fn place(&self, rect: PreciseRect) -> IRect {
        PreciseRect::new(
            (rect.x - self.x) * self.scale,
            (rect.y - self.y) * self.scale,
            rect.w * self.scale,
            rect.h * self.scale,
        )
        .rounded()
    }

    fn compose(&self, tiles: &[TileImage]) -> Image {
        let mut out = Image {
            bgra: vec![0; self.width as usize * self.height as usize * 4],
            width: self.width,
            height: self.height,
        };
        for tile in tiles {
            let to = self.place(tile.rect);
            let size = (to.w as u32, to.h as u32);
            if size == (tile.image.width, tile.image.height) {
                blit(tile.image, &mut out, to);
            } else {
                blit(&resample(tile.image, size.0, size.1), &mut out, to);
            }
        }
        out
    }
}

/// Merges pins as they are arranged on the screen. Gaps stay transparent. `None` if there are
/// no pins or the image would be too large.
pub fn compose(tiles: &[TileImage]) -> Option<Image> {
    Some(Layout::new(tiles)?.compose(tiles))
}

/// The images of a group after its annotations were drawn into them.
pub struct Flattened {
    /// In the order of the tiles.
    pub images: Vec<Image>,
    pub zoom: f64,
}

/// Draws annotations across a whole group of pins and cuts the result apart again.
/// `elements` are in screen pixels relative to the top left corner of the group.
pub fn flatten(
    elements: &[Element],
    tiles: &[TileImage],
    rasterize: impl Fn(&str, f32, u32) -> Option<Image>,
) -> Option<Flattened> {
    let layout = Layout::new(tiles)?;
    let mut merged = layout.compose(tiles);
    let scaled: Vec<_> = elements
        .iter()
        .map(|e| e.scaled(layout.scale as f32))
        .collect();
    Canvas::new(&mut merged.bgra, merged.width).draw(&scaled, Point::default(), rasterize);
    Some(Flattened {
        images: tiles
            .iter()
            .map(|t| crop(&merged, layout.place(t.rect)))
            .collect(),
        zoom: 1.0 / layout.scale,
    })
}

/// Copies `src` to `to`, which has the size of `src`, cutting off what does not fit.
fn blit(src: &Image, dst: &mut Image, to: IRect) {
    let width = dst.width as usize;
    let columns = (to.w as usize).min(width.saturating_sub(to.x as usize));
    let rows = src.pixels().chunks_exact(src.width as usize);
    let dst_rows = dst.pixels_mut().chunks_exact_mut(width).skip(to.y as usize);
    for (src, dst) in rows.zip(dst_rows) {
        dst[to.x as usize..][..columns].copy_from_slice(&src[..columns]);
    }
}

/// Cuts out the part of `src` that `rect` covers.
fn crop(src: &Image, rect: IRect) -> Image {
    let row = src.width as usize * 4;
    let columns = rect.x as usize * 4..(rect.right() as usize * 4).min(row);
    let rows = src
        .bgra
        .chunks_exact(row)
        .skip(rect.y as usize)
        .take(rect.h as usize);
    let mut out = Image {
        bgra: Vec::with_capacity(rect.w as usize * rect.h as usize * 4),
        width: (columns.len() / 4) as u32,
        height: rows.len() as u32,
    };
    rows.for_each(|row| out.bgra.extend_from_slice(&row[columns.clone()]));
    out
}

/// Normalised triangle filter weights for every destination pixel, each with the index of the
/// first source pixel they apply to.
fn filter_weights(src: usize, dst: usize) -> Vec<(usize, Vec<f32>)> {
    let ratio = src as f32 / dst as f32;
    let support = ratio.max(1.0);
    (0..dst)
        .map(|i| {
            let center = (i as f32 + 0.5) * ratio;
            let first = (center - support).floor().max(0.0) as usize;
            let last = ((center + support).ceil() as usize).min(src);
            let mut weights: Vec<f32> = (first..last)
                .map(|s| (1.0 - (s as f32 + 0.5 - center).abs() / support).max(0.0))
                .collect();
            let sum: f32 = weights.iter().sum();
            weights.iter_mut().for_each(|w| *w /= sum);
            (first, weights)
        })
        .collect()
}

/// Scales with a triangle filter: bilinear when enlarging, area averaging when shrinking.
fn resample(src: &Image, width: u32, height: u32) -> Image {
    let (src_w, dst_w) = (src.width as usize, width as usize);
    let pixels = src.pixels();
    let sum = |weights: &[f32], pixel: &dyn Fn(usize) -> [u8; 4]| {
        let mut acc = [0.0; 4];
        for (i, weight) in weights.iter().enumerate() {
            for (acc, value) in acc.iter_mut().zip(pixel(i)) {
                *acc += f32::from(value) * weight;
            }
        }
        acc.map(|v: f32| v.round() as u8)
    };
    let columns = filter_weights(src_w, dst_w);
    let narrowed: Vec<[u8; 4]> = pixels
        .chunks_exact(src_w)
        .flat_map(|row| {
            columns
                .iter()
                .map(|(first, weights)| sum(weights, &|i| row[first + i]))
        })
        .collect();
    let rows = filter_weights(src.height as usize, height as usize);
    let out: Vec<[u8; 4]> = rows
        .iter()
        .flat_map(|(first, weights)| {
            let narrowed = &narrowed[first * dst_w..];
            (0..dst_w).map(move |x| sum(weights, &|i| narrowed[i * dst_w + x]))
        })
        .collect();
    Image {
        bgra: out.into_flattened(),
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::document::Shape;

    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];
    const WHITE: [u8; 4] = [255; 4];

    fn solid(width: u32, height: u32, color: [u8; 4]) -> Image {
        Image {
            bgra: vec![color; (width * height) as usize].into_flattened(),
            width,
            height,
        }
    }

    fn tile(id: u64, group: u64, left: i32, top: i32, right: i32, bottom: i32) -> Tile {
        Tile {
            id,
            group,
            rect: IRect::from_edges(left, top, right, bottom),
        }
    }

    fn snap(moving: IRect, tiles: &[Tile]) -> Option<Snap> {
        find_snap(moving, tiles, false)
    }

    #[test]
    fn zoom_is_limited_by_size() {
        assert_eq!(clamp_zoom(0.01, 1000, 1000), 0.05);
        assert_eq!(clamp_zoom(20.0, 100, 48), 10.0);
        assert_eq!(clamp_zoom(0.1, 100, 48), 0.5);
        assert_eq!(clamp_zoom(1.5, 100, 48), 1.5);
        assert!(clamp_zoom(1.0, 1, 1) >= 10.0, "tiny images do not panic");
    }

    #[test]
    fn nearby_edges_snap() {
        let tiles = [tile(1, 1, 0, 0, 100, 100)];
        let right = snap(IRect::new(105, 3, 50, 50), &tiles).unwrap();
        assert_eq!(
            (right.side, right.rect),
            (Side::Right, IRect::new(100, 0, 50, 50))
        );
        // Too deep inside is pushed out; along the edge it stays where it is.
        let inside = snap(IRect::new(94, 30, 50, 50), &tiles).unwrap();
        assert_eq!(inside.rect, IRect::new(100, 30, 50, 50));
    }

    #[test]
    fn distant_stacked_and_corner_touching_pins_do_not_snap() {
        let tiles = [tile(1, 1, 0, 0, 100, 100)];
        assert_eq!(snap(IRect::new(130, 0, 50, 50), &tiles), None);
        assert_eq!(snap(IRect::new(60, 20, 50, 50), &tiles), None);
        assert_eq!(snap(IRect::new(104, 92, 50, 50), &tiles), None);
        assert_eq!(snap(IRect::new(104, 0, 0, 50), &tiles), None);
    }

    #[test]
    fn seams_inside_a_group_do_not_snap() {
        let row = [tile(1, 1, 0, 0, 100, 100), tile(2, 1, 100, 0, 200, 100)];
        let top = snap(IRect::new(80, -55, 40, 50), &row).unwrap();
        assert_eq!(
            (top.side, top.rect),
            (Side::Top, IRect::new(80, -50, 40, 50))
        );
        // The notch of a staircase is an outer edge on two sides.
        let stairs = [tile(1, 1, 0, 0, 100, 100), tile(2, 1, 50, 100, 150, 200)];
        let notch = snap(IRect::new(103, 52, 50, 40), &stairs).unwrap();
        assert_eq!(notch.rect, IRect::new(100, 60, 50, 40));
    }

    #[test]
    fn nearest_edge_wins() {
        let tiles = [tile(1, 1, 0, 0, 100, 100), tile(2, 2, 0, 110, 100, 210)];
        let snap = snap(IRect::new(0, 102, 100, 6), &tiles).unwrap();
        assert_eq!((snap.target, snap.rect.y), (1, 100));
    }

    #[test]
    fn letting_go_takes_a_longer_pull() {
        let tiles = [tile(1, 1, 0, 0, 100, 100)];
        let at = |x| IRect::new(x, 0, 50, 50);
        assert!(find_snap(at(116), &tiles, false).is_none());
        assert!(find_snap(at(116), &tiles, true).is_some());
        assert!(find_snap(at(121), &tiles, true).is_none());
    }

    #[test]
    fn adjacency_needs_a_long_shared_edge() {
        let a = IRect::new(0, 0, 100, 100);
        assert!(are_adjacent(a, IRect::from_edges(100, 20, 150, 60)));
        assert!(!are_adjacent(a, IRect::from_edges(101, 20, 150, 60)));
        assert!(!are_adjacent(a, IRect::from_edges(100, 92, 150, 140)));
        assert!(!are_adjacent(a, IRect::from_edges(90, 0, 150, 60)));
    }

    #[test]
    fn close_button_sits_in_the_top_right() {
        let row = [
            (1, IRect::new(0, 0, 100, 100)),
            (2, IRect::new(100, 0, 100, 100)),
        ];
        assert_eq!(close_button_holder(row.into_iter()), Some(2));
        let column = [
            (5, IRect::new(0, 100, 100, 100)),
            (4, IRect::new(0, 0, 100, 100)),
        ];
        assert_eq!(close_button_holder(column.into_iter()), Some(4));
        assert_eq!(close_button_holder([].into_iter()), None);
    }

    #[test]
    fn stitch_button_is_centred_on_the_seam() {
        let me = IRect::new(100, 50, 100, 100);
        let other = IRect::new(0, 0, 100, 100);
        // The seam spans y 50..100 on the screen, 0..50 in the window.
        let button = stitch_button(me, other, Side::Right, 1.0);
        assert_eq!(button, Rect::new(6.0, 14.0, 22.0, 22.0));
        let doubled = stitch_button(me, other, Side::Left, 2.0);
        assert_eq!(doubled, Rect::new(44.0, 12.0, 44.0, 44.0));
    }

    #[test]
    fn attaching_removes_fractions_between_neighbours() {
        let target = PreciseRect::new(0.0, 0.3, 99.7, 100.0);
        let moving = PreciseRect::new(100.0, 0.0, 50.0, 60.0);
        let attached = moving.attach(target, Side::Right);
        assert_eq!((attached.x, attached.y), (99.7, 0.3));
        let bottom = PreciseRect::new(100.0, 40.0, 50.0, 60.0).attach(target, Side::Right);
        assert!((bottom.bottom() - 100.3).abs() < 1e-9);
    }

    #[test]
    fn same_zoom_is_merged_at_native_resolution() {
        let (red, blue) = (solid(2, 2, RED), solid(2, 2, BLUE));
        let at = |x, y, image| TileImage {
            rect: PreciseRect::new(x, y, 4.0, 4.0),
            image,
            zoom: 2.0,
        };
        let merged = compose(&[at(10.0, 10.0, &red), at(12.0, 14.0, &blue)]).unwrap();
        assert_eq!((merged.width, merged.height), (3, 4));
        let gap = [0; 4];
        let expected = [
            [RED, RED, gap],
            [RED, RED, gap],
            [gap, BLUE, BLUE],
            [gap, BLUE, BLUE],
        ];
        assert_eq!(merged.pixels(), expected.as_flattened());
    }

    #[test]
    fn mixed_zoom_is_merged_as_seen_on_the_screen() {
        let (red, blue) = (solid(2, 2, RED), solid(2, 2, BLUE));
        let tiles = [
            TileImage {
                rect: PreciseRect::new(0.0, 0.0, 2.0, 2.0),
                image: &red,
                zoom: 1.0,
            },
            TileImage {
                rect: PreciseRect::new(2.0, 0.0, 4.0, 4.0),
                image: &blue,
                zoom: 2.0,
            },
        ];
        let merged = compose(&tiles).unwrap();
        assert_eq!((merged.width, merged.height), (6, 4));
        assert_eq!(merged.pixels()[5], BLUE);
        assert_eq!(merged.pixels()[3 * 6], [0; 4]);

        let far = PreciseRect::new(f64::from(MAX_CANVAS_SIDE) + 5.0, 0.0, 2.0, 2.0);
        assert!(
            compose(&[
                tiles[0],
                TileImage {
                    rect: far,
                    ..tiles[0]
                }
            ])
            .is_none()
        );
        assert!(compose(&[]).is_none());
    }

    #[test]
    fn repeated_zooming_loses_neither_pixels_nor_contact() {
        let image = Image {
            bgra: (0..10_000)
                .flat_map(|i| [(i % 251) as u8, 7, 19, 255])
                .collect(),
            width: 100,
            height: 100,
        };
        let mut a = PreciseRect::new(0.0, 0.0, 100.0, 100.0);
        let mut b = PreciseRect::new(100.0, 0.0, 100.0, 100.0);
        let mut zoom = 1.0;
        for _ in 0..14 {
            a = a.scale_about(17, 5, 1.0 / ZOOM_STEP);
            b = b.scale_about(17, 5, 1.0 / ZOOM_STEP);
            zoom /= ZOOM_STEP;
            assert_eq!(a.rounded().right(), b.rounded().x);
        }
        let tiles = [a, b].map(|rect| TileImage {
            rect,
            image: &image,
            zoom,
        });
        let merged = compose(&tiles).unwrap();
        assert_eq!((merged.width, merged.height), (200, 100));
        for x in [0, 100] {
            assert!(crop(&merged, IRect::new(x, 0, 100, 100)) == image);
        }
        assert_eq!(
            a.scale_about(17, 5, 1.0 / zoom).rounded(),
            IRect::new(0, 0, 100, 100)
        );
    }

    #[test]
    fn annotations_cross_the_seam_and_keep_the_resolution() {
        for zoom in [1.0, 2.0] {
            let image = solid((20.0 / zoom) as u32, (20.0 / zoom) as u32, WHITE);
            let tiles = [0.0, 20.0].map(|x| TileImage {
                rect: PreciseRect::new(x, 0.0, 20.0, 20.0),
                image: &image,
                zoom,
            });
            let element = Element {
                id: 1,
                bounds: Rect::new(4.0, 4.0, 32.0, 12.0),
                stroke: 0xFFFF_0000,
                stroke_width: 2.0,
                shape: Shape::Rect,
            };
            let out = flatten(&[element], &tiles, |_, _, _| None).unwrap();
            assert_eq!((out.images.len(), out.zoom), (2, zoom));
            for flat in &out.images {
                assert_eq!((flat.width, flat.height), (image.width, image.height));
                assert!(flat.pixels().iter().any(|p| *p != WHITE));
            }
        }
    }

    #[test]
    fn resampling_keeps_flat_colours_and_averages_details() {
        assert_eq!(resample(&solid(7, 5, BLUE), 13, 3), solid(13, 3, BLUE));
        let stripes = Image {
            bgra: (0..64)
                .flat_map(|i| [if i % 2 == 0 { 0 } else { 200 }; 4])
                .collect(),
            width: 8,
            height: 8,
        };
        for pixel in resample(&stripes, 2, 2).pixels() {
            assert!((90..=110).contains(&pixel[0]), "{pixel:?}");
        }
    }
}
