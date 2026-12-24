//! Text recognition: cuts detected lines out for the SVTR model and decodes its output.

use super::detect::Quad;
use super::resize::{Sample, bilinear};
use super::runtime::Tensor;
use crate::image::Image;

/// Lines are scaled to this height.
const HEIGHT: usize = 48;
const MIN_WIDTH: f32 = 320.0;
const MAX_WIDTH: f32 = 3200.0;

/// How a line lies in the image.
#[derive(Clone, Copy, Debug)]
struct Orientation {
    /// Length divided by height, along the direction of reading.
    aspect: f32,
    /// Taller than wide: read from bottom to top after turning it.
    vertical: bool,
}

fn orientation(&[tl, tr, br, bl]: &Quad) -> Orientation {
    let width = tl.distance(tr).max(br.distance(bl)).max(1.0);
    let height = tl.distance(bl).max(tr.distance(br)).max(1.0);
    let vertical = height >= width * 1.5;
    Orientation {
        aspect: if vertical {
            height / width
        } else {
            width / height
        },
        vertical,
    }
}

/// Length divided by height. Lines of similar aspect make efficient batches.
pub fn aspect(quad: &Quad) -> f32 {
    orientation(quad).aspect
}

/// Cuts out `quads`, straightens and scales them. Shorter ones are padded on the right.
pub fn prepare(image: &Image, quads: &[Quad]) -> Tensor {
    let widths = quads.iter().map(|quad| aspect(quad) * HEIGHT as f32);
    let width = widths.fold(MIN_WIDTH, f32::max).min(MAX_WIDTH) as usize;
    let mut tensor = Tensor::zeroed(quads.len(), HEIGHT, width);

    let pixels = image.pixels();
    let (src_w, src_h) = (image.width as usize, image.height as usize);
    let pixel = |x: usize, y: usize| pixels[y * src_w + x];
    for (quad, out) in quads
        .iter()
        .zip(tensor.data.chunks_exact_mut(3 * HEIGHT * width))
    {
        let [tl, tr, br, bl] = *quad;
        let Orientation { aspect, vertical } = orientation(quad);
        let line_width = ((aspect * HEIGHT as f32).ceil() as usize).clamp(1, width);
        for y in 0..HEIGHT {
            let down = (y as f32 + 0.5) / HEIGHT as f32;
            for x in 0..line_width {
                let along = (x as f32 + 0.5) / line_width as f32;
                let (u, v) = if vertical {
                    (1.0 - down, along)
                } else {
                    (along, down)
                };
                let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
                let at_x = lerp(lerp(tl.x, tr.x, u), lerp(bl.x, br.x, u), v);
                let at_y = lerp(lerp(tl.y, tr.y, u), lerp(bl.y, br.y, u), v);
                let x_sample = Sample::at(at_x - 0.5, src_w);
                let y_sample = Sample::at(at_y - 0.5, src_h);
                for (channel, value) in bilinear(pixel, x_sample, y_sample).iter().enumerate() {
                    out[(channel * HEIGHT + y) * width + x] = value / 127.5 - 1.0;
                }
            }
        }
    }
    tensor
}

/// The characters a model can produce. Class 0 is "no character".
pub struct Dictionary(Vec<String>);

impl Dictionary {
    /// One character per line; the space, which such a file cannot show, comes last.
    pub fn parse(text: &str) -> Self {
        let characters = text.lines().map(str::to_string);
        Self(
            std::iter::once(String::new())
                .chain(characters)
                .chain([" ".into()])
                .collect(),
        )
    }

    /// CTC decoding: runs of the same class are one character, unless "none" separates them.
    pub fn decode(&self, classes: &[u32]) -> String {
        let runs = classes.chunk_by(|a, b| a == b);
        runs.filter_map(|run| self.0.get(run[0] as usize))
            .map(String::as_str)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Point;

    #[test]
    fn repeated_classes_collapse_unless_separated() {
        let dictionary = Dictionary::parse("a\r\nb\r\nc\r\n");
        assert_eq!(dictionary.decode(&[0, 1, 1, 0, 1, 2, 2]), "aab");
        assert_eq!(dictionary.decode(&[3, 4, 1]), "c a");
        assert_eq!(dictionary.decode(&[0, 0, 0]), "");
        assert_eq!(
            dictionary.decode(&[99, 2]),
            "b",
            "unknown classes are skipped"
        );
    }

    fn quad(x: f32, y: f32, w: f32, h: f32) -> Quad {
        [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(dx, dy)| Point::new(x + dx, y + dy))
    }

    #[test]
    fn lines_are_scaled_padded_and_turned() {
        // Black on the left half, white on the right.
        let image = Image {
            bgra: (0..200 * 100)
                .flat_map(|i| [if i % 200 < 100 { 0 } else { 255 }; 4])
                .collect(),
            width: 200,
            height: 100,
        };
        // 2:1 is scaled to 96 x 48; the vertical strip in the middle to 48 / 10 * 100 = 480.
        let tensor = prepare(
            &image,
            &[quad(0.0, 0.0, 200.0, 100.0), quad(95.0, 0.0, 10.0, 100.0)],
        );
        assert_eq!((tensor.batch, tensor.height, tensor.width), (2, 48, 480));
        let at = |line: usize, x: usize, y: usize| tensor.data[line * 3 * 48 * 480 + y * 480 + x];
        assert_eq!(
            (at(0, 10, 20), at(0, 80, 20), at(0, 96, 20)),
            (-1.0, 1.0, 0.0)
        );
        // The strip is turned counterclockwise: its right side ends up on top.
        assert_eq!((at(1, 200, 5), at(1, 200, 42)), (1.0, -1.0));
    }
}
