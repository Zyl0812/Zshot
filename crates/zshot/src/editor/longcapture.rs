//! Stitches the frames of a scrolling capture into one tall image.

use crate::image::Image;
use crate::simd::U8x32;

/// The longest side a Direct3D 11 texture can have.
pub const MAX_HEIGHT: usize = 16384;
/// Similarity (0 to 1) below which two frames are considered unrelated.
const MIN_SCORE: f64 = 0.9;
/// Fewer new rows than this are more likely noise than scrolling.
const MIN_NEW_ROWS: usize = 3;

fn to_gray(bgra: &[u8]) -> Vec<u8> {
    let luma =
        |&[b, g, r, _]: &[u8; 4]| (29 * u32::from(b) + 150 * u32::from(g) + 77 * u32::from(r)) >> 8;
    bgra.as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| luma(pixel) as u8)
        .collect()
}

/// Sum of absolute differences.
fn sad(a: &[u8], b: &[u8]) -> u64 {
    let (a_chunks, a_tail) = a.as_chunks::<32>();
    let (b_chunks, b_tail) = b.as_chunks::<32>();
    let chunks = a_chunks
        .iter()
        .zip(b_chunks)
        .map(|(a, b)| U8x32::load(a).sad(U8x32::load(b)));
    let tail = a_tail
        .iter()
        .zip(b_tail)
        .map(|(a, b)| u64::from(a.abs_diff(*b)));
    chunks.sum::<u64>() + tail.sum::<u64>()
}

/// Looks for the bottom rows of `previous` in `current` and returns the first row below them.
///
/// `None` if there is no good match, or if a second one elsewhere is nearly as good: on blank or
/// repetitive content the real offset cannot be told.
fn find_new_rows(previous: &[u8], current: &[u8], width: usize) -> Option<usize> {
    let height = previous.len() / width;
    let strip = (height / 4).clamp(4, 32);
    if height <= strip {
        return None;
    }
    let wanted = &previous[(height - strip) * width..];
    let mut best = u64::MAX;
    let scores: Vec<Option<u64>> = (0..=height - strip)
        .map(|y| {
            // A position twice as bad as the best one so far matters no longer.
            let limit = best.saturating_mul(2);
            let candidate = &current[y * width..][..wanted.len()];
            let mut rows = wanted
                .chunks_exact(width)
                .zip(candidate.chunks_exact(width));
            let score = rows.try_fold(0, |sum, (a, b)| {
                Some(sum + sad(a, b)).filter(|sum| *sum <= limit)
            })?;
            best = best.min(score);
            Some(score)
        })
        .collect();

    let found = scores.iter().position(|score| *score == Some(best))?;
    let ambiguous = scores
        .iter()
        .enumerate()
        .filter(|(y, _)| y.abs_diff(found) > strip)
        .any(|(_, score)| score.is_some_and(|score| score <= best.saturating_mul(2)));
    let similarity = 1.0 - best as f64 / (wanted.len() * 255) as f64;
    (similarity >= MIN_SCORE && !ambiguous).then_some(found + strip)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Nothing new, or no reliable match.
    Unchanged,
    Extended,
    /// The new rows would exceed the maximum height. The image is complete.
    Full,
}

pub struct Stitcher {
    width: usize,
    max_height: usize,
    pixels: Vec<u8>,
    segments: usize,
    /// The last frame that contributed, as grayscale.
    previous: Vec<u8>,
}

impl Stitcher {
    /// Starts with the first frame, a packed BGRA8 image of the given width.
    pub fn new(frame: Vec<u8>, width: u32, max_height: usize) -> Option<Self> {
        let width = width as usize;
        if width == 0 || frame.is_empty() || frame.len() > max_height * width * 4 {
            return None;
        }
        Some(Self {
            width,
            max_height,
            previous: to_gray(&frame),
            pixels: frame,
            segments: 1,
        })
    }

    pub fn segments(&self) -> usize {
        self.segments
    }

    pub fn height(&self) -> usize {
        self.pixels.len() / (self.width * 4)
    }

    /// Appends what a frame of the same size shows below the previous one.
    pub fn push(&mut self, frame: &[u8]) -> Progress {
        let gray = to_gray(frame);
        if gray.len() != self.previous.len() {
            return Progress::Unchanged;
        }
        let Some(first_new) = find_new_rows(&self.previous, &gray, self.width) else {
            return Progress::Unchanged;
        };
        let new_rows = gray.len() / self.width - first_new;
        if new_rows < MIN_NEW_ROWS {
            return Progress::Unchanged;
        }
        if self.height() + new_rows > self.max_height {
            return Progress::Full;
        }
        self.pixels
            .extend_from_slice(&frame[first_new * self.width * 4..]);
        self.segments += 1;
        self.previous = gray;
        Progress::Extended
    }

    pub fn finish(self) -> Image {
        Image {
            width: self.width as u32,
            height: self.height() as u32,
            bgra: self.pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 70;

    /// A page without repetition; row `y` differs from every other row.
    fn page(rows: usize) -> Vec<u8> {
        let mut state = 1u32;
        std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let v = (state >> 24) as u8;
            [v, v.wrapping_add(9), v / 2, 255]
        })
        .take(rows * WIDTH)
        .flatten()
        .collect()
    }

    fn window(page: &[u8], top: usize, rows: usize) -> &[u8] {
        &page[top * WIDTH * 4..][..rows * WIDTH * 4]
    }

    #[test]
    fn sad_covers_chunks_and_tail() {
        let a: Vec<u8> = (0..70).collect();
        let b: Vec<u8> = (0..70).map(|v| 100 - v).collect();
        let expected: u64 = a
            .iter()
            .zip(&b)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        assert_eq!(sad(&a, &b), expected);
    }

    #[test]
    fn scrolling_reproduces_the_page() {
        let page = page(400);
        let mut stitcher =
            Stitcher::new(window(&page, 0, 120).to_vec(), WIDTH as u32, 1000).unwrap();
        for (top, progress) in [
            (0, Progress::Unchanged),
            (2, Progress::Unchanged),
            (3, Progress::Extended),
            (40, Progress::Extended),
            (125, Progress::Extended),
            // Scrolled so far that the frames no longer overlap.
            (280, Progress::Unchanged),
            (200, Progress::Extended),
            // Scrolled back up.
            (150, Progress::Unchanged),
        ] {
            assert_eq!(stitcher.push(window(&page, top, 120)), progress, "{top}");
        }
        assert_eq!((stitcher.segments(), stitcher.height()), (5, 320));
        let image = stitcher.finish();
        assert_eq!((image.width, image.height), (WIDTH as u32, 320));
        assert!(image.bgra == window(&page, 0, 320));
    }

    #[test]
    fn noise_is_tolerated() {
        let page = page(200);
        let mut noisy = window(&page, 30, 100).to_vec();
        noisy
            .iter_mut()
            .step_by(5)
            .for_each(|v| *v = v.saturating_add(4));
        let mut stitcher =
            Stitcher::new(window(&page, 0, 100).to_vec(), WIDTH as u32, 1000).unwrap();
        assert_eq!(stitcher.push(&noisy), Progress::Extended);
        assert_eq!(stitcher.height(), 130);
    }

    #[test]
    fn repetitive_content_is_not_guessed() {
        let blank = vec![255; 100 * WIDTH * 4];
        let mut stitcher = Stitcher::new(blank.clone(), WIDTH as u32, 1000).unwrap();
        assert_eq!(stitcher.push(&blank), Progress::Unchanged);

        // The same 25 rows over and over, scrolled by 10.
        let tile = page(25);
        let page: Vec<u8> = tile.iter().copied().cycle().take(200 * WIDTH * 4).collect();
        let mut stitcher =
            Stitcher::new(window(&page, 0, 200 - 60).to_vec(), WIDTH as u32, 1000).unwrap();
        assert_eq!(
            stitcher.push(window(&page, 10, 200 - 60)),
            Progress::Unchanged
        );
    }

    #[test]
    fn height_is_limited() {
        let page = page(300);
        let first = window(&page, 0, 100).to_vec();
        assert!(Stitcher::new(first.clone(), WIDTH as u32, 99).is_none());
        let mut stitcher = Stitcher::new(first, WIDTH as u32, 130).unwrap();
        assert_eq!(stitcher.push(window(&page, 30, 100)), Progress::Extended);
        assert_eq!(stitcher.push(window(&page, 40, 100)), Progress::Full);
        assert_eq!(stitcher.height(), 130);
        assert_eq!(stitcher.push(&page[..40]), Progress::Unchanged);
    }
}
