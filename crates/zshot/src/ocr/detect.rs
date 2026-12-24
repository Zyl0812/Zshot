//! Text detection: prepares an image for the DBNet model and turns its probability map into
//! boxes around lines of text.

use super::resize::{Sample, bilinear};
use super::runtime::Tensor;
use crate::geom::Point;
use crate::image::Image;

/// The longer side is reduced to this many pixels.
const MAX_SIDE: u32 = 960;
/// The network halves its input five times.
const SIDE_MULTIPLE: u32 = 32;
const PIXEL_THRESHOLD: f32 = 0.2;
const BOX_THRESHOLD: f32 = 0.45;
/// The model marks a shrunken core of the text; boxes grow by this ratio to cover all of it.
const UNCLIP_RATIO: f32 = 1.4;
const MIN_SIDE: f32 = 3.0;
const MIN_AREA: usize = 9;
const MAX_CANDIDATES: usize = 3000;
/// Mean and standard deviation of the training images, per channel in B, G, R order.
const NORMALIZE: [(f32, f32); 3] = [(0.485, 0.229), (0.456, 0.224), (0.406, 0.225)];

/// A detected line of text: its corners, clockwise from the top left one.
pub type Quad = [Point; 4];

/// The size an image is treated as. Tiny ones are padded so that the network has a chance.
fn padded_size(width: u32, height: u32) -> (u32, u32) {
    if width + height < 64 {
        (width.max(32), height.max(32))
    } else {
        (width, height)
    }
}

/// The size of the network input for a (padded) image.
fn input_size(width: u32, height: u32) -> (u32, u32) {
    let ratio = (MAX_SIDE as f32 / width.max(height) as f32).min(1.0);
    let side = |len: u32| {
        let scaled = (len as f32 * ratio) as u32;
        ((scaled + SIDE_MULTIPLE / 2) / SIDE_MULTIPLE).max(1) * SIDE_MULTIPLE
    };
    (side(width), side(height))
}

pub fn prepare(image: &Image) -> Tensor {
    let (padded_w, padded_h) = padded_size(image.width, image.height);
    let (width, height) = input_size(padded_w, padded_h);
    let (width, height) = (width as usize, height as usize);
    let pixels = image.pixels();
    let (src_w, src_h) = (image.width as usize, image.height as usize);
    let pixel = |x: usize, y: usize| {
        if x < src_w && y < src_h {
            pixels[y * src_w + x]
        } else {
            [0; 4]
        }
    };

    let mut tensor = Tensor::zeroed(1, height, width);
    let columns = Sample::axis(padded_w as usize, width);
    let rows = Sample::axis(padded_h as usize, height);
    for (y, row) in rows.iter().enumerate() {
        for (x, column) in columns.iter().enumerate() {
            let color = bilinear(pixel, *column, *row);
            for (channel, (value, (mean, deviation))) in color.iter().zip(NORMALIZE).enumerate() {
                let at = (channel * height + y) * width + x;
                tensor.data[at] = (value / 255.0 - mean) / deviation;
            }
        }
    }
    tensor
}

/// A rectangle at any angle.
#[derive(Clone, Copy, Debug)]
struct RotatedRect {
    center: Point,
    /// Unit vector along the width.
    axis: Point,
    width: f32,
    height: f32,
}

impl RotatedRect {
    /// Offsets of `p` from the centre along the width and the height.
    fn local(&self, p: Point) -> (f32, f32) {
        let (dx, dy) = (p.x - self.center.x, p.y - self.center.y);
        (
            dx * self.axis.x + dy * self.axis.y,
            dy * self.axis.x - dx * self.axis.y,
        )
    }

    /// Clockwise from the top left corner.
    fn corners(&self) -> Quad {
        let corner = |along: f32, across: f32| {
            let (u, v) = (along * self.width / 2.0, across * self.height / 2.0);
            self.center.offset(
                u * self.axis.x - v * self.axis.y,
                u * self.axis.y + v * self.axis.x,
            )
        };
        let mut points = [
            corner(-1.0, -1.0),
            corner(1.0, -1.0),
            corner(1.0, 1.0),
            corner(-1.0, 1.0),
        ];
        points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        let [a, b, c, d] = points;
        let (top_left, bottom_left) = if b.y > a.y { (a, b) } else { (b, a) };
        let (top_right, bottom_right) = if d.y > c.y { (c, d) } else { (d, c) };
        [top_left, top_right, bottom_right, bottom_left]
    }

    fn grown_by(self, margin: f32) -> Self {
        Self {
            width: self.width + 2.0 * margin,
            height: self.height + 2.0 * margin,
            ..self
        }
    }
}

/// Andrew's monotone chain.
fn convex_hull(points: &mut [Point]) -> Vec<Point> {
    fn half(points: impl Iterator<Item = Point>) -> Vec<Point> {
        let mut hull: Vec<Point> = Vec::new();
        for p in points {
            while let [.., a, b] = hull[..]
                && (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x) <= 0.0
            {
                hull.pop();
            }
            hull.push(p);
        }
        // The last point is the first one of the other half.
        hull.pop();
        hull
    }
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let mut hull = half(points.iter().copied());
    hull.extend(half(points.iter().rev().copied()));
    hull
}

/// The smallest rectangle around a convex polygon; one of its sides lies on the polygon.
fn min_area_rect(hull: &[Point]) -> Option<RotatedRect> {
    if hull.len() < 3 {
        return None;
    }
    let next = hull.iter().cycle().skip(1);
    let candidates = hull.iter().zip(next).filter_map(|(a, b)| {
        let len = a.distance(*b);
        if len <= 1e-6 {
            return None;
        }
        let (ux, uy) = ((b.x - a.x) / len, (b.y - a.y) / len);
        let range = |project: &dyn Fn(&Point) -> f32| {
            hull.iter()
                .map(project)
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), v| {
                    (min.min(v), max.max(v))
                })
        };
        let (min_u, max_u) = range(&|p| p.x * ux + p.y * uy);
        let (min_v, max_v) = range(&|p| p.y * ux - p.x * uy);
        let (u, v) = ((min_u + max_u) / 2.0, (min_v + max_v) / 2.0);
        Some(RotatedRect {
            center: Point::new(u * ux - v * uy, u * uy + v * ux),
            axis: Point::new(ux, uy),
            width: max_u - min_u,
            height: max_v - min_v,
        })
    });
    candidates.min_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))
}

/// The probability that every pixel belongs to text.
pub struct TextMap<'a> {
    pub data: &'a [f32],
    pub width: usize,
    pub height: usize,
}

impl TextMap<'_> {
    /// The mean probability inside `rect`.
    fn score(&self, rect: &RotatedRect) -> f32 {
        let corners = rect.corners();
        let range = |value: fn(&Point) -> f32, len: usize| {
            let min = corners.iter().map(value).fold(f32::INFINITY, f32::min);
            let max = corners.iter().map(value).fold(f32::NEG_INFINITY, f32::max);
            let clamp = |v: f32| v.clamp(0.0, (len - 1) as f32) as usize;
            clamp(min.floor())..=clamp(max.ceil())
        };
        let upright = rect.axis.x.abs() < 1e-4 || rect.axis.y.abs() < 1e-4;
        let (mut sum, mut count) = (0.0, 0);
        for y in range(|p| p.y, self.height) {
            for x in range(|p| p.x, self.width) {
                let (u, v) = rect.local(Point::new(x as f32 + 0.5, y as f32 + 0.5));
                let inside =
                    u.abs() <= (rect.width + 1.0) / 2.0 && v.abs() <= (rect.height + 1.0) / 2.0;
                if upright || inside {
                    sum += self.data[y * self.width + x];
                    count += 1;
                }
            }
        }
        sum / count.max(1) as f32
    }

    /// Finds connected areas of likely text and returns the pixels on their borders. Areas too
    /// small to be text are left out.
    fn outlines(&self) -> Vec<Vec<Point>> {
        let (width, height) = (self.width, self.height);
        let text: Vec<bool> = self.data.iter().map(|p| *p > PIXEL_THRESHOLD).collect();
        let mut seen = vec![false; text.len()];
        let mut outlines = Vec::new();
        let mut candidates = 0;
        let mut area = Vec::new();
        for start in 0..width * height {
            if !text[start] || seen[start] {
                continue;
            }
            candidates += 1;
            if candidates > MAX_CANDIDATES {
                break;
            }
            seen[start] = true;
            area.clear();
            area.push(start);
            let mut outline = Vec::new();
            let mut next = 0;
            while next < area.len() {
                let at = area[next];
                next += 1;
                let (x, y) = (at % width, at / width);
                let at_edge = x == 0 || x + 1 == width || y == 0 || y + 1 == height;
                if at_edge
                    || !(text[at - 1] && text[at + 1] && text[at - width] && text[at + width])
                {
                    outline.push(Point::new(x as f32, y as f32));
                }
                for ny in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                    for nx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                        let neighbor = ny * width + nx;
                        if text[neighbor] && !seen[neighbor] {
                            seen[neighbor] = true;
                            area.push(neighbor);
                        }
                    }
                }
            }
            if area.len() >= MIN_AREA {
                outlines.push(outline);
            }
        }
        outlines
    }

    /// The boxes around all lines of text, in pixels of an image of the given size.
    pub fn boxes(&self, width: u32, height: u32) -> Vec<Quad> {
        let (padded_w, padded_h) = padded_size(width, height);
        let scale_x = padded_w as f32 / self.width as f32;
        let scale_y = padded_h as f32 / self.height as f32;
        let to_image = |p: Point| {
            Point::new(
                (p.x * scale_x).round().clamp(0.0, width as f32),
                (p.y * scale_y).round().clamp(0.0, height as f32),
            )
        };
        self.outlines()
            .iter_mut()
            .filter_map(|outline| {
                let rect = min_area_rect(&convex_hull(outline))?;
                if rect.width.min(rect.height) < MIN_SIDE || self.score(&rect) < BOX_THRESHOLD {
                    return None;
                }
                let perimeter = 2.0 * (rect.width + rect.height);
                let margin = rect.width * rect.height * UNCLIP_RATIO / perimeter;
                Some(rect.grown_by(margin).corners().map(to_image))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_sizes_are_multiples_of_32() {
        assert_eq!(input_size(1200, 600), (960, 480));
        assert_eq!(input_size(100, 50), (96, 64));
        assert_eq!(input_size(5000, 20), (960, 32));
        assert_eq!(padded_size(20, 16), (32, 32));
        assert_eq!(padded_size(100, 16), (100, 16));
    }

    #[test]
    fn input_is_normalised_per_channel_and_padded() {
        let image = Image {
            bgra: [255, 0, 0, 255].repeat(16 * 16),
            width: 16,
            height: 16,
        };
        let tensor = prepare(&image);
        assert_eq!((tensor.width, tensor.height), (32, 32));
        let at = |channel: usize, x: usize, y: usize| tensor.data[(channel * 32 + y) * 32 + x];
        assert!((at(0, 3, 3) - (1.0 - 0.485) / 0.229).abs() < 1e-5);
        assert!((at(1, 3, 3) + 0.456 / 0.224).abs() < 1e-5);
        assert!(
            (at(0, 30, 3) + 0.485 / 0.229).abs() < 1e-5,
            "the padding is black"
        );
    }

    #[test]
    fn hull_and_rect_of_a_tilted_square() {
        let mut points: Vec<Point> = (0..=10)
            .flat_map(|a| (0..=10).map(move |b| Point::new((a + b) as f32, (a - b) as f32)))
            .collect();
        let hull = convex_hull(&mut points);
        assert_eq!(hull.len(), 4);
        let rect = min_area_rect(&hull).unwrap();
        let side = 10.0 * 2f32.sqrt();
        assert!((rect.width - side).abs() < 1e-3 && (rect.height - side).abs() < 1e-3);
        assert!(min_area_rect(&hull[..2]).is_none());
        assert!(convex_hull(&mut [Point::default(); 5]).len() < 3);
    }

    #[test]
    fn a_bar_of_text_becomes_one_box() {
        let inside = |i: usize| (10..=50).contains(&(i % 64)) && (20..=32).contains(&(i / 64));
        let data: Vec<f32> = (0..64 * 64)
            .map(|i| if inside(i) { 0.92 } else { 0.01 })
            .collect();
        let map = TextMap {
            data: &data,
            width: 64,
            height: 64,
        };
        let boxes = map.boxes(128, 64);
        let [[tl, tr, br, bl]] = boxes[..] else {
            panic!("{boxes:?}");
        };
        // Grown on all sides, and twice as wide in the image as in the map.
        assert!(tl.x < 20.0 && tl.y < 20.0 && tl.x == bl.x && tl.y == tr.y);
        assert!(br.x > 100.0 && br.y > 32.0 && br.x == tr.x && br.y == bl.y);
    }

    #[test]
    fn specks_and_weak_areas_are_ignored() {
        let mut data = vec![0.0; 64 * 64];
        data[64 * 5 + 5] = 1.0;
        for y in 20..30 {
            data[64 * y + 10..64 * y + 50].fill(0.3);
        }
        let map = TextMap {
            data: &data,
            width: 64,
            height: 64,
        };
        assert!(map.boxes(64, 64).is_empty());
    }
}
