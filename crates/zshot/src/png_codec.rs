//! BGRA8 screenshots to PNG. Small images go through the `png` crate; large ones are split into
//! strips that are filtered and compressed on several cores, then joined into one zlib stream.

use std::thread;

use crate::error::{Error, Result};
use crate::image::Image;
use crate::simd::{U8x16, U8x32};

const STRIPS: usize = 8;
/// Below this size starting threads costs more than it saves.
const MIN_PARALLEL_ROWS: u32 = 256;
const MIN_PARALLEL_PIXELS: usize = 512 * 512;

/// PNG filter type 1: every byte is stored as the difference to the pixel on its left.
const FILTER_SUB: u8 = 1;

fn row(image: &Image, y: usize) -> &[u8] {
    let len = image.width as usize * 4;
    &image.bgra[y * len..][..len]
}

fn is_opaque(image: &Image) -> bool {
    let (chunks, tail) = image.bgra.as_chunks::<32>();
    let min = chunks
        .iter()
        .fold(U8x32::splat(255), |min, chunk| min.min(U8x32::load(chunk)));
    let mut lanes = [0; 32];
    min.store(&mut lanes);
    lanes
        .iter()
        .chain(tail)
        .skip(3)
        .step_by(4)
        .all(|a| *a == 255)
}

/// Encodes as RGB if no pixel is transparent, else as RGBA.
pub fn encode(image: &Image) -> Result<Vec<u8>> {
    let (width, height) = (image.width as usize, image.height as usize);
    if width == 0 || height == 0 || image.bgra.len() != width * height * 4 {
        return Err(Error::new("PNG encode failed: invalid image"));
    }
    let color = if is_opaque(image) {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    };
    encode_as(image, color).map_err(|e| Error::new(format!("PNG encode failed: {e}")))
}

fn encode_as(image: &Image, color: png::ColorType) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header()?;
    if image.height < MIN_PARALLEL_ROWS || image.pixels().len() < MIN_PARALLEL_PIXELS {
        writer.write_image_data(&swapped_pixels(image, color))?;
    } else {
        writer.write_chunk(png::chunk::IDAT, &compress_strips(image, color))?;
    }
    writer.finish()?;
    Ok(out)
}

fn swapped_pixels(image: &Image, color: png::ColorType) -> Vec<u8> {
    let samples = color.samples();
    let mut out = Vec::with_capacity(image.pixels().len() * samples);
    for &[b, g, r, a] in image.pixels() {
        out.extend_from_slice(&[r, g, b, a][..samples]);
    }
    out
}

/// Filters and compresses horizontal strips in parallel and joins them into a zlib stream.
fn compress_strips(image: &Image, color: png::ColorType) -> Vec<u8> {
    let height = image.height as usize;
    let compress = |strip: usize| {
        let rows = strip * height / STRIPS..(strip + 1) * height / STRIPS;
        let filtered = match color {
            png::ColorType::Rgb => filter_rgb(image, rows),
            _ => filter_rgba(image, rows),
        };
        let deflated = deflate(&filtered, strip + 1 == STRIPS);
        (deflated, adler32(&filtered), filtered.len())
    };
    let strips: Vec<_> = thread::scope(|scope| {
        let compress = &compress;
        let workers: Vec<_> = (0..STRIPS)
            .map(|i| scope.spawn(move || compress(i)))
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("PNG worker panicked"))
            .collect()
    });

    let mut zlib = vec![0x78, 0x01];
    let mut checksum = 1;
    for (deflated, adler, len) in &strips {
        zlib.extend_from_slice(deflated);
        checksum = adler32_combine(checksum, *adler, *len);
    }
    zlib.extend_from_slice(&checksum.to_be_bytes());
    zlib
}

/// Sub-filtered RGB scanlines. Four pixels at a time: 16 BGRA bytes become 12 RGB deltas.
fn filter_rgb(image: &Image, rows: std::ops::Range<usize>) -> Vec<u8> {
    let pack = U8x16::load(&[2, 1, 0, 6, 5, 4, 10, 9, 8, 14, 13, 12, 0, 0, 0, 0]);
    let row_len = 1 + image.width as usize * 3;
    // Every vector store writes 4 bytes too many, which the next one overwrites.
    let mut out = vec![0; row_len * rows.len() + 4];
    for (i, y) in rows.clone().enumerate() {
        let dst = &mut out[i * row_len..][..row_len + 4];
        dst[0] = FILTER_SUB;
        let mut dst = &mut dst[1..];
        let (chunks, tail) = row(image, y).as_chunks::<16>();
        let mut prev = U8x16::splat(0);
        for chunk in chunks {
            let cur = U8x16::load(chunk);
            let delta = cur.wrapping_sub(cur.delayed_by_4(prev)).shuffle(pack);
            delta.store(dst.first_chunk_mut().expect("row has 4 spare bytes"));
            dst = &mut dst[12..];
            prev = cur;
        }
        let mut left = last_pixel(chunks);
        for (&[b, g, r, _], out) in tail
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<3>().0)
        {
            *out = [
                r.wrapping_sub(left[2]),
                g.wrapping_sub(left[1]),
                b.wrapping_sub(left[0]),
            ];
            left = [b, g, r, 0];
        }
    }
    out.truncate(row_len * rows.len());
    out
}

/// Sub-filtered RGBA scanlines, eight pixels at a time.
fn filter_rgba(image: &Image, rows: std::ops::Range<usize>) -> Vec<u8> {
    // Swaps B and R in every pixel.
    let swap = U8x32::load(&std::array::from_fn(|i| {
        [2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15][i % 16]
    }));
    let row_len = 1 + image.width as usize * 4;
    let mut out = vec![0; row_len * rows.len()];
    for (dst, y) in out.chunks_exact_mut(row_len).zip(rows) {
        let (filter, dst) = dst.split_first_mut().expect("rows are never empty");
        *filter = FILTER_SUB;
        let (chunks, tail) = row(image, y).as_chunks::<32>();
        let (dst_chunks, dst_tail) = dst.as_chunks_mut::<32>();
        let mut prev = U8x32::splat(0);
        for (chunk, out) in chunks.iter().zip(dst_chunks) {
            let cur = U8x32::load(chunk).shuffle(swap);
            cur.wrapping_sub(cur.delayed_by_4(prev)).store(out);
            prev = cur;
        }
        let mut left = last_pixel(chunks);
        for (px, out) in tail
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_tail.as_chunks_mut::<4>().0)
        {
            *out = [2, 1, 0, 3].map(|c| px[c].wrapping_sub(left[c]));
            left = *px;
        }
    }
    out
}

/// The BGRA pixel before the tail, or zero when the tail starts the row.
fn last_pixel<const N: usize>(chunks: &[[u8; N]]) -> [u8; 4] {
    chunks
        .last()
        .and_then(|chunk| chunk.last_chunk())
        .copied()
        .unwrap_or_default()
}

/// Huffman codes of RFC 1951's fixed block type, already in the bit order they are written.
struct FixedCodes {
    literal: [(u32, u32); 288],
    distance: [u32; 32],
}

static FIXED_CODES: FixedCodes = {
    const fn code(value: u32, bits: u32) -> (u32, u32) {
        (value.reverse_bits() >> (32 - bits), bits)
    }
    let mut literal = [(0, 0); 288];
    let mut distance = [0; 32];
    let mut i = 0;
    while i < 288 {
        literal[i as usize] = match i {
            0..144 => code(0x30 + i, 8),
            144..256 => code(0x190 + i - 144, 9),
            256..280 => code(i - 256, 7),
            _ => code(0xC0 + i - 280, 8),
        };
        i += 1;
    }
    let mut i = 0;
    while i < 32 {
        distance[i as usize] = code(i, 5).0;
        i += 1;
    }
    FixedCodes { literal, distance }
};

/// Splits a match length (3..=258) into its symbol, extra bit count and extra bits.
fn length_code(len: u32) -> (usize, u32, u32) {
    match len {
        ..11 => (254 + len as usize, 0, 0),
        258 => (285, 0, 0),
        _ => {
            let offset = len - 3;
            let extra = offset.ilog2() - 2;
            let symbol = 257 + 4 * (extra + 1) + ((offset >> extra) & 3);
            (symbol as usize, extra, offset & ((1 << extra) - 1))
        }
    }
}

/// Splits a match distance (1..=32768) into its symbol, extra bit count and extra bits.
fn distance_code(distance: u32) -> (usize, u32, u32) {
    let offset = distance - 1;
    if offset < 4 {
        return (offset as usize, 0, 0);
    }
    let extra = offset.ilog2() - 1;
    let symbol = 2 * (extra + 1) + ((offset >> extra) & 1);
    (symbol as usize, extra, offset & ((1 << extra) - 1))
}

struct BitWriter {
    out: Vec<u8>,
    bits: u64,
    len: u32,
}

impl BitWriter {
    /// At most 32 bits may be waiting between two calls of `flush`.
    #[inline(always)]
    fn put(&mut self, value: u32, len: u32) {
        self.bits |= u64::from(value) << self.len;
        self.len += len;
    }

    #[inline(always)]
    fn flush(&mut self) {
        if self.len >= 32 {
            self.out
                .extend_from_slice(&(self.bits as u32).to_le_bytes());
            self.bits >>= 32;
            self.len -= 32;
        }
    }

    #[inline(always)]
    fn literal(&mut self, byte: u8) {
        let (code, len) = FIXED_CODES.literal[usize::from(byte)];
        self.put(code, len);
        self.flush();
    }

    fn copy(&mut self, len: u32, distance: u32) {
        let (symbol, extra, bits) = length_code(len);
        let (code, code_len) = FIXED_CODES.literal[symbol];
        self.put(code, code_len);
        self.put(bits, extra);
        self.flush();
        let (symbol, extra, bits) = distance_code(distance);
        self.put(FIXED_CODES.distance[symbol], 5);
        self.put(bits, extra);
        self.flush();
    }

    fn align_to_byte(&mut self) {
        let bytes = self.len.div_ceil(8) as usize;
        self.out
            .extend_from_slice(&self.bits.to_le_bytes()[..bytes]);
        (self.bits, self.len) = (0, 0);
    }
}

/// One-probe LZ77 with fixed Huffman codes: a fraction of zlib's cost, slightly larger output.
///
/// Unless `last` is set the result ends with an empty stored block, which pads it to a whole
/// byte so that independently compressed strips can simply be concatenated.
fn deflate(input: &[u8], last: bool) -> Vec<u8> {
    const WINDOW: usize = 32768;
    const MAX_MATCH: usize = 258;

    let word = |at: usize| u32::from_le_bytes(input[at..at + 4].try_into().expect("4 bytes"));
    let hash = |word: u32| (word.wrapping_mul(0x1E35_A7BD) >> 20) as usize;
    // Position + 1 of the latest occurrence of each hash; small enough to stay in the L1 cache.
    let mut seen = [0u32; 4096];
    let mut writer = BitWriter {
        out: Vec::with_capacity(input.len() / 2 + 64),
        bits: 0,
        len: 0,
    };
    writer.put(u32::from(last), 1);
    writer.put(1, 2);

    let match_limit = input.len().saturating_sub(12);
    let mut pos = 0;
    let mut misses = 0;
    while pos < match_limit {
        let current = word(pos);
        let candidate = seen[hash(current)] as usize;
        seen[hash(current)] = pos as u32 + 1;
        let found =
            candidate > 0 && pos + 1 - candidate <= WINDOW && word(candidate - 1) == current;
        if found {
            let start = candidate - 1;
            let max = (input.len() - pos).min(MAX_MATCH);
            let len = 4 + common_prefix(&input[start + 4..], &input[pos + 4..pos + max]);
            writer.copy(len as u32, (pos - start) as u32);
            pos += len;
            misses = 0;
            // Also remember a position inside the match, so that runs continue.
            if pos < match_limit {
                seen[hash(word(pos - 2))] = pos as u32 - 1;
            }
        } else {
            // Look for matches less often while none are found, as in photos.
            let step = (1 + misses / 32).min(4).min(match_limit - pos);
            input[pos..pos + step]
                .iter()
                .for_each(|b| writer.literal(*b));
            pos += step;
            misses += 1;
        }
    }
    input[pos..].iter().for_each(|b| writer.literal(*b));

    let (end_of_block, len) = FIXED_CODES.literal[256];
    writer.put(end_of_block, len);
    if last {
        writer.align_to_byte();
    } else {
        writer.put(0, 3);
        writer.align_to_byte();
        writer.out.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
    }
    writer.out
}

/// How many leading bytes of `b` equal those of `a`, which is at least as long.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let (a_words, _) = a[..b.len()].as_chunks::<8>();
    let (b_words, _) = b.as_chunks::<8>();
    for (i, (x, y)) in a_words.iter().zip(b_words).enumerate() {
        let difference = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if difference != 0 {
            return i * 8 + difference.trailing_zeros() as usize / 8;
        }
    }
    let done = b_words.len() * 8;
    done + a[done..]
        .iter()
        .zip(&b[done..])
        .take_while(|(x, y)| x == y)
        .count()
}

const ADLER_BASE: u32 = 65521;

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1, 0);
    // The longest run whose sums cannot overflow a u32.
    for run in bytes.chunks(5552) {
        for byte in run {
            a += u32::from(*byte);
            b += a;
        }
        a %= ADLER_BASE;
        b %= ADLER_BASE;
    }
    b << 16 | a
}

/// The checksum of two concatenated parts, given the length of the second one.
fn adler32_combine(first: u32, second: u32, second_len: usize) -> u32 {
    let base = u64::from(ADLER_BASE);
    let split = |adler: u32| (u64::from(adler & 0xFFFF), u64::from(adler >> 16));
    let (a1, b1) = split(first);
    let (a2, b2) = split(second);
    let len = second_len as u64 % base;
    let a = (a1 + a2 + base - 1) % base;
    let b = (b1 + b2 + len * a1 + base - len) % base;
    (b << 16 | a) as u32
}

/// Decodes an 8-bit RGB or RGBA PNG, verifying its checksums.
pub fn decode(png: &[u8]) -> Result<Image> {
    let fail = |e: png::DecodingError| Error::new(format!("PNG decode failed: {e}"));
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .map_err(fail)?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| Error::new("PNG is too large"))?;
    let mut data = vec![0; size];
    let info = reader.next_frame(&mut data).map_err(fail)?;
    let bgra = match (info.color_type, info.bit_depth) {
        (png::ColorType::Rgb, png::BitDepth::Eight) => data
            .as_chunks()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [b, g, r, 255])
            .collect(),
        (png::ColorType::Rgba, png::BitDepth::Eight) => data
            .as_chunks()
            .0
            .iter()
            .flat_map(|&[r, g, b, a]| [b, g, r, a])
            .collect(),
        _ => return Err(Error::new("only 8-bit RGB and RGBA PNGs are supported")),
    };
    Ok(Image {
        bgra,
        width: info.width,
        height: info.height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Image {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Image {
            bgra: pixels.flat_map(|(x, y)| pixel(x, y)).collect(),
            width,
            height,
        }
    }

    /// Checks that encoding loses nothing and returns the number of channels in the file.
    #[track_caller]
    fn channels(image: &Image) -> usize {
        let png = encode(image).unwrap();
        assert!(decode(&png).unwrap() == *image, "pixels differ");
        let reader = png::Decoder::new(std::io::Cursor::new(&png))
            .read_info()
            .unwrap();
        reader.info().color_type.samples()
    }

    fn noise(x: u32, y: u32) -> u32 {
        (y * 4099 + x)
            .wrapping_mul(0x9E37_79B1)
            .rotate_left(13)
            .wrapping_mul(0x85EB_CA77)
    }

    #[test]
    fn invalid_input_is_rejected() {
        assert!(encode(&Image::default()).is_err());
        let short = Image {
            bgra: vec![0; 12],
            width: 2,
            height: 2,
        };
        assert!(encode(&short).is_err());
        assert!(decode(b"not a png").is_err());
    }

    #[test]
    fn small_images_keep_alpha_only_if_needed() {
        assert_eq!(channels(&image(3, 2, |x, y| [x as u8, y as u8, 7, 255])), 3);
        assert_eq!(
            channels(&image(3, 2, |x, y| [x as u8, y as u8, 7, x as u8])),
            4
        );
    }

    #[test]
    fn large_images_survive_the_parallel_path() {
        // 1021 leaves a tail behind both vector loops.
        for width in [1021, 1024] {
            let flat = image(width, 300, |x, y| [x as u8, 32, (y / 28) as u8, 255]);
            assert_eq!(channels(&flat), 3);
            let random = image(width, 300, |x, y| {
                let [b, g, r, _] = noise(x, y).to_le_bytes();
                [b, g, r, 255]
            });
            assert_eq!(channels(&random), 3);
            let holes = image(width, 300, |x, y| {
                [x as u8, y as u8, 7, if x < 9 { 0 } else { 255 }]
            });
            assert_eq!(channels(&holes), 4);
        }
    }

    #[test]
    fn opacity_is_checked_for_every_pixel() {
        for at in 0..41 {
            assert!(!is_opaque(&image(41, 1, |x, _| [
                0,
                0,
                0,
                if x == at { 254 } else { 255 }
            ])));
        }
    }

    #[test]
    fn deflate_symbols_cover_the_whole_range() {
        // First length and distance of every symbol, from RFC 1951.
        let lengths = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
            115, 131, 163, 195, 227, 258,
        ];
        for len in 3..=258 {
            let (symbol, _, bits) = length_code(len);
            assert_eq!(lengths[symbol - 257] + bits, len);
        }
        let distances = [
            1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025,
            1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
        ];
        for distance in 1..=32768 {
            let (symbol, _, bits) = distance_code(distance);
            assert_eq!(distances[symbol] + bits, distance);
        }
    }

    #[test]
    fn adler32_of_parts_equals_adler32_of_the_whole() {
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        let bytes: Vec<u8> = (0..150_000u32).map(|i| (i * 37 + 13) as u8).collect();
        for split in [0, 1, 70_000, 150_000] {
            let (a, b) = bytes.split_at(split);
            assert_eq!(
                adler32_combine(adler32(a), adler32(b), b.len()),
                adler32(&bytes)
            );
        }
    }
}
