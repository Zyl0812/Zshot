//! Draws annotations into BGRA8 images. The live preview shows the same coverage masks, so what
//! is exported is what was on the screen.

use crate::editor::document::{self, Element, Shape};
use crate::geom::{IRect, Point, Rect};
use crate::image::Image;

/// A horizontal run of pixels with equal coverage. Shared with the native renderer.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverageRun {
    pub y: i32,
    pub x0: i32,
    pub x1: i32,
    pub alpha: u32,
}

/// How much of every pixel in `bounds` a shape covers, from 0 to 255.
#[derive(Clone, Debug, PartialEq)]
pub struct CoverageMask {
    pub bounds: IRect,
    pub alpha: Vec<u8>,
}

impl CoverageMask {
    fn new(bounds: IRect) -> Self {
        Self {
            bounds,
            alpha: vec![0; bounds.w as usize * bounds.h as usize],
        }
    }

    /// The rows of the mask with their y coordinate.
    fn rows(&self) -> impl Iterator<Item = (i32, &[u8])> {
        (self.bounds.y..).zip(self.alpha.chunks_exact(self.bounds.w as usize))
    }

    /// Merges neighbouring pixels of equal, non-zero coverage.
    pub fn runs(&self) -> Vec<CoverageRun> {
        let mut runs = Vec::new();
        for (y, row) in self.rows() {
            let mut x = self.bounds.x;
            for run in row.chunk_by(|a, b| a == b) {
                let x0 = x;
                x += run.len() as i32;
                if run[0] != 0 {
                    runs.push(CoverageRun {
                        y,
                        x0,
                        x1: x,
                        alpha: run[0].into(),
                    });
                }
            }
        }
        runs
    }
}

/// Coverage of an antialiased path with round caps. Overlapping segments take the maximum, so
/// joints do not get darker.
fn stroke_mask(points: &[Point], thickness: f32) -> Option<CoverageMask> {
    let radius = thickness.max(1.0) / 2.0;
    let reach = radius + 0.5;
    let area = |a: Point, b: Point| {
        IRect::from_edges(
            (a.x.min(b.x) - reach).floor() as i32,
            (a.y.min(b.y) - reach).floor() as i32,
            (a.x.max(b.x) + reach).ceil() as i32,
            (a.y.max(b.y) + reach).ceil() as i32,
        )
    };
    let bounds = document::segments(points)
        .map(|(a, b)| area(a, b))
        .reduce(IRect::union)?;
    let mut mask = CoverageMask::new(bounds);
    for (a, b) in document::segments(points) {
        let area = area(a, b);
        for y in area.y..area.bottom() {
            let row = (y - bounds.y) as usize * bounds.w as usize;
            for x in area.x..area.right() {
                let center = Point::new(x as f32 + 0.5, y as f32 + 0.5);
                let distance = document::distance_to_segment(center, a, b);
                let alpha = ((reach - distance).clamp(0.0, 1.0) * 255.0).round() as u8;
                let pixel = &mut mask.alpha[row + (x - bounds.x) as usize];
                *pixel = alpha.max(*pixel);
            }
        }
    }
    Some(mask)
}

fn triangle_contains([a, b, c]: [Point; 3], p: Point) -> bool {
    let side = |a: Point, b: Point| (p.x - b.x) * (a.y - b.y) - (a.x - b.x) * (p.y - b.y);
    let sides = [side(a, b), side(b, c), side(c, a)];
    sides.iter().all(|s| *s >= 0.0) || sides.iter().all(|s| *s <= 0.0)
}

/// Coverage of the union of `triangles`, from 4 x 4 samples per pixel. Sampling the union in one
/// pass keeps shared edges from showing.
fn triangles_mask(triangles: &[[Point; 3]]) -> CoverageMask {
    let points = || triangles.iter().flatten();
    let min = |f: fn(&Point) -> f32| points().map(f).fold(f32::MAX, f32::min).floor() as i32;
    let max = |f: fn(&Point) -> f32| points().map(f).fold(f32::MIN, f32::max).ceil() as i32;
    let mut mask = CoverageMask::new(IRect::from_edges(
        min(|p| p.x),
        min(|p| p.y),
        max(|p| p.x),
        max(|p| p.y),
    ));
    let bounds = mask.bounds;
    let sample = |i: i32| (i as f32 + 0.5) / 4.0;
    for (i, alpha) in mask.alpha.iter_mut().enumerate() {
        let x = (bounds.x + i as i32 % bounds.w) as f32;
        let y = (bounds.y + i as i32 / bounds.w) as f32;
        let hits = (0..16)
            .map(|s| Point::new(x + sample(s % 4), y + sample(s / 4)))
            .filter(|p| triangles.iter().any(|t| triangle_contains(*t, *p)))
            .count();
        *alpha = (hits * 255).div_ceil(16) as u8;
    }
    mask
}

/// The coverage of a stroked shape; `None` for mosaics and text, which are drawn differently.
pub fn element_mask(element: &Element) -> Option<CoverageMask> {
    match &element.shape {
        Shape::Rect => {
            let r = element.bounds;
            let corners = [
                r.origin(),
                Point::new(r.right(), r.y),
                Point::new(r.right(), r.bottom()),
                Point::new(r.x, r.bottom()),
                r.origin(),
            ];
            stroke_mask(&corners, element.stroke_width)
        }
        Shape::Pen { points } => stroke_mask(points, element.stroke_width),
        Shape::Arrow { start, end } => {
            document::arrow_triangles(*start, *end, element.stroke_width)
                .map(|triangles| triangles_mask(&triangles))
        }
        Shape::Mosaic { .. } | Shape::Text { .. } => None,
    }
}

/// One averaged cell of a mosaic stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MosaicTile {
    pub rect: Rect,
    pub argb: u32,
}

/// A mutable, tightly packed BGRA8 image.
pub struct Canvas<'a> {
    pixels: &'a mut [[u8; 4]],
    width: usize,
}

impl<'a> Canvas<'a> {
    /// `bgra` holds whole rows of `width` pixels.
    pub fn new(bgra: &'a mut [u8], width: u32) -> Self {
        Self {
            pixels: bgra.as_chunks_mut().0,
            width: width as usize,
        }
    }

    fn height(&self) -> usize {
        self.pixels.len() / self.width
    }

    fn pixel(&mut self, x: i32, y: i32) -> Option<&mut [u8; 4]> {
        let inside = (0..self.width as i32).contains(&x) && y >= 0;
        inside
            .then(|| self.pixels.get_mut(y as usize * self.width + x as usize))
            .flatten()
    }

    fn blend_mask(&mut self, mask: &CoverageMask, argb: u32) {
        let color = argb.to_le_bytes();
        let opacity = f32::from(color[3]) / (255.0 * 255.0);
        for (y, row) in mask.rows() {
            for (x, alpha) in (mask.bounds.x..).zip(row).filter(|(_, alpha)| **alpha != 0) {
                let Some(pixel) = self.pixel(x, y) else {
                    continue;
                };
                let a = f32::from(*alpha) * opacity;
                for (dst, src) in pixel.iter_mut().zip(color) {
                    *dst = (f32::from(src) * a + f32::from(*dst) * (1.0 - a)).round() as u8;
                }
            }
        }
    }

    /// Draws a premultiplied text bitmap with its top left corner at `(x, y)`.
    fn blend_text(&mut self, text: &Image, x: i32, y: i32) {
        let rows = text
            .bgra
            .as_chunks::<4>()
            .0
            .chunks_exact(text.width.max(1) as usize);
        for (y, row) in (y..).zip(rows) {
            for (x, src) in (x..).zip(row).filter(|(_, src)| src[3] != 0) {
                let Some(pixel) = self.pixel(x, y) else {
                    continue;
                };
                let keep = 1.0 - f32::from(src[3]) / 255.0;
                for (dst, src) in pixel.iter_mut().zip(src) {
                    // Float to integer casts saturate.
                    *dst = (f32::from(*src) + f32::from(*dst) * keep).round() as u8;
                }
            }
        }
    }

    /// The part of a mosaic cell that lies on this image, given the image's place on the grid.
    fn cell_area(&self, (cx, cy): (i32, i32), block: i32, origin: (i32, i32)) -> Option<CellArea> {
        let clip = |start: i32, limit: usize| {
            let end = (start + block).clamp(0, limit as i32) as usize;
            start.clamp(0, limit as i32) as usize..end
        };
        let area = CellArea {
            x: clip(cx * block - origin.0, self.width),
            y: clip(cy * block - origin.1, self.height()),
        };
        (!area.x.is_empty() && !area.y.is_empty()).then_some(area)
    }

    fn rows(&self, area: &CellArea) -> impl Iterator<Item = &[[u8; 4]]> {
        area.y
            .clone()
            .map(|y| &self.pixels[y * self.width..][area.x.clone()])
    }

    fn mean(&self, area: &CellArea) -> [u8; 4] {
        let mut sum = [0u32; 4];
        for pixel in self.rows(area).flatten() {
            for (sum, value) in sum.iter_mut().zip(pixel) {
                *sum += u32::from(*value);
            }
        }
        let count = (area.x.len() * area.y.len()) as u32;
        sum.map(|sum| (sum / count) as u8)
    }

    /// Fills every cell under a mosaic stroke with its mean colour.
    fn draw_mosaic(&mut self, points: &[Point], block: i32, origin: (i32, i32)) {
        for cell in document::mosaic_cells(points, block) {
            let Some(area) = self.cell_area(cell, block, origin) else {
                continue;
            };
            let mean = self.mean(&area);
            for y in area.y {
                self.pixels[y * self.width..][area.x.clone()].fill(mean);
            }
        }
    }

    /// What [`Self::draw`] would paint for a mosaic stroke, as coloured rectangles for the
    /// preview. `origin` is the position of this image within the edited one.
    pub fn mosaic_tiles(
        &self,
        points: &[Point],
        block: i32,
        origin: (i32, i32),
    ) -> Vec<MosaicTile> {
        document::mosaic_cells(points, block)
            .into_iter()
            .filter_map(|(cx, cy)| {
                let area = self.cell_area((cx, cy), block, origin)?;
                let [b, g, r, _] = self.mean(&area);
                let size = block as f32;
                Some(MosaicTile {
                    rect: Rect::new(cx as f32 * size, cy as f32 * size, size, size),
                    argb: u32::from_le_bytes([b, g, r, 0xFF]),
                })
            })
            .collect()
    }

    /// Bakes `elements` into the image, whose top left corner is `origin` in their coordinates.
    pub fn draw(
        &mut self,
        elements: &[Element],
        origin: Point,
        rasterize: impl Fn(&str, f32, u32) -> Option<Image>,
    ) {
        for element in elements {
            let mut local = element.clone();
            local.move_by(-origin.x, -origin.y);
            match &element.shape {
                Shape::Mosaic { points, block } => {
                    // Not `local`: the cells are anchored to the grid of the edited image.
                    let origin = (origin.x.floor() as i32, origin.y.floor() as i32);
                    self.draw_mosaic(points, *block, origin);
                }
                Shape::Text { text, font_size } => {
                    if let Some(text) = rasterize(text, *font_size, element.stroke) {
                        let at = local.bounds.origin();
                        self.blend_text(&text, at.x.floor() as i32, at.y.floor() as i32);
                    }
                }
                _ => {
                    if let Some(mask) = element_mask(&local) {
                        self.blend_mask(&mask, element.stroke);
                    }
                }
            }
        }
    }
}

struct CellArea {
    x: std::ops::Range<usize>,
    y: std::ops::Range<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: [u8; 4] = [0, 0, 0, 255];

    fn pt(x: f32, y: f32) -> Point {
        Point::new(x, y)
    }

    fn element(stroke_width: f32, shape: Shape) -> Element {
        Element {
            id: 1,
            bounds: Rect::new(10.0, 12.0, 28.0, 20.0),
            stroke: 0xFFFF_FFFF,
            stroke_width,
            shape,
        }
    }

    fn arrow(start: Point, end: Point) -> Element {
        element(3.0, Shape::Arrow { start, end })
    }

    fn pen() -> Element {
        let points = vec![pt(6.0, 6.0), pt(40.0, 30.0), pt(20.0, 56.0)];
        element(4.0, Shape::Pen { points })
    }

    fn mosaic(points: &[Point]) -> Element {
        element(
            1.0,
            Shape::Mosaic {
                points: points.to_vec(),
                block: 16,
            },
        )
    }

    /// An image in which no two neighbouring pixels are equal.
    fn gradient(width: u32, height: u32) -> Vec<[u8; 4]> {
        (0..height)
            .flat_map(|y| (0..width).map(move |x| [x as u8, y as u8, (x + y) as u8, 255]))
            .collect()
    }

    fn draw(image: &mut [[u8; 4]], width: u32, element: &Element, origin: Point) {
        let canvas = &mut Canvas::new(image.as_flattened_mut(), width);
        canvas.draw(std::slice::from_ref(element), origin, |_, _, _| None);
    }

    #[test]
    fn runs_merge_equal_coverage_and_skip_gaps() {
        let mask = CoverageMask {
            bounds: IRect::new(10, 20, 4, 2),
            alpha: vec![0, 7, 7, 0, 3, 0, 9, 9],
        };
        let run = |y, x0, x1, alpha| CoverageRun { y, x0, x1, alpha };
        assert_eq!(
            mask.runs(),
            [run(20, 11, 13, 7), run(21, 10, 11, 3), run(21, 12, 14, 9)]
        );
    }

    #[test]
    fn mosaic_flattens_whole_cells_and_nothing_else() {
        for start in [16.0, 21.0, 28.0, 33.5] {
            let original = gradient(96, 64);
            let mut image = original.clone();
            let stroke = mosaic(&[pt(start, 30.0), pt(start + 30.0, 34.0)]);
            draw(&mut image, 96, &stroke, pt(0.0, 0.0));
            let mut flattened = 0;
            for cell in 0..24 {
                let (cx, cy) = (cell % 6 * 16, cell / 6 * 16);
                let pixels = || (0..256).map(|i| (cy + i / 16) * 96 + cx + i % 16);
                if pixels().all(|i| image[i] == original[i]) {
                    continue;
                }
                flattened += 1;
                assert!(pixels().all(|i| image[i] == image[cy * 96 + cx]));
            }
            assert!(flattened >= 6, "{flattened}");
        }
    }

    #[test]
    fn mosaic_preview_equals_the_export() {
        let original = gradient(64, 64);
        let stroke = mosaic(&[pt(20.0, 20.0), pt(130.0, 90.0)]);
        // The image is a crop that starts between two grid lines.
        let origin = (70, 50);
        let mut preview = original.clone();
        let points = [pt(20.0, 20.0), pt(130.0, 90.0)];
        let tiles = Canvas::new(preview.as_flattened_mut(), 64).mosaic_tiles(&points, 16, origin);
        assert!(!tiles.is_empty());
        for tile in tiles {
            for (i, pixel) in preview.iter_mut().enumerate() {
                let at = pt((i % 64 + 70) as f32, (i / 64 + 50) as f32);
                if tile.rect.contains(at) {
                    *pixel = tile.argb.to_le_bytes();
                }
            }
        }
        let mut export = original;
        draw(&mut export, 64, &stroke, pt(70.0, 50.0));
        assert!(preview == export);
    }

    #[test]
    fn mosaic_beyond_the_edge_ignores_missing_pixels() {
        let mut image = vec![[10, 20, 30, 255]; 32 * 32];
        draw(&mut image, 32, &mosaic(&[pt(-8.0, 16.0)]), pt(0.0, 0.0));
        assert!(image.iter().all(|p| *p == [10, 20, 30, 255]));
    }

    #[test]
    fn exported_strokes_equal_their_masks() {
        let elements = [
            pen(),
            element(3.0, Shape::Rect),
            arrow(pt(8.0, 10.0), pt(54.0, 38.0)),
        ];
        for element in elements {
            let mut image = vec![BLACK; 64 * 64];
            draw(&mut image, 64, &element, pt(0.0, 0.0));
            let mask = element_mask(&element).unwrap();
            for run in mask.runs() {
                for x in run.x0..run.x1 {
                    assert_eq!(u32::from(image[(run.y * 64 + x) as usize][0]), run.alpha);
                }
            }
            let covered = mask.alpha.iter().filter(|a| **a != 0).count();
            assert_eq!(image.iter().filter(|p| **p != BLACK).count(), covered);
        }
    }

    #[test]
    fn strokes_have_soft_edges_at_any_angle() {
        let arrows = (0..6).map(|i| {
            let angle = (i as f32 * 15.0).to_radians();
            arrow(
                pt(8.0, 32.0),
                pt(8.0 + 48.0 * angle.cos(), 32.0 + 48.0 * angle.sin()),
            )
        });
        for element in arrows.chain([pen()]) {
            let mask = element_mask(&element).unwrap();
            assert!(mask.alpha.iter().filter(|a| **a == 255).count() > 10);
            assert!(mask.alpha.iter().filter(|a| (1..255).contains(*a)).count() > 20);
            for pair in mask.runs().windows(2) {
                assert!(pair[0].y < pair[1].y || pair[0].x1 <= pair[1].x0);
            }
        }
    }

    #[test]
    fn arrow_gets_wider_towards_the_head() {
        let mut image = vec![BLACK; 64 * 32];
        draw(
            &mut image,
            64,
            &arrow(pt(4.0, 16.0), pt(60.0, 16.0)),
            pt(0.0, 0.0),
        );
        let width_at = |x: usize| (0..32).filter(|y| image[y * 64 + x] != BLACK).count();
        let (tail, neck, head) = (width_at(8), width_at(40), width_at(46));
        assert!(
            tail >= 1 && neck > tail + 2 && head > neck,
            "{tail} {neck} {head}"
        );
    }

    #[test]
    fn text_is_blended_premultiplied_at_its_origin() {
        let glyph = Image {
            bgra: [[255; 4], [128; 4], [0; 4], [0, 255, 0, 255]].concat(),
            width: 2,
            height: 2,
        };
        let text = Shape::Text {
            text: "Zshot".into(),
            font_size: 20.0,
        };
        let mut image = vec![[0, 0, 100, 255]; 64 * 32];
        Canvas::new(image.as_flattened_mut(), 64).draw(
            &[element(1.0, text)],
            pt(0.0, 2.0),
            |text, size, argb| {
                assert_eq!((text, size, argb), ("Zshot", 20.0, 0xFFFF_FFFF));
                Some(glyph.clone())
            },
        );
        // The element is at (10, 12) and the image starts at y = 2.
        assert_eq!(image[10 * 64 + 10], [255; 4]);
        assert_eq!(image[10 * 64 + 11], [128, 128, 178, 255]);
        assert_eq!(image[11 * 64 + 10], [0, 0, 100, 255]);
        assert_eq!(image[11 * 64 + 11], [0, 255, 0, 255]);
        assert_eq!(image.iter().filter(|p| **p != [0, 0, 100, 255]).count(), 3);
    }
}
