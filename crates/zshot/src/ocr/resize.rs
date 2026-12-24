//! Bilinear sampling shared by both models.

/// Where to read along one axis: between `from` and `to`, `t` of the way.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub from: usize,
    pub to: usize,
    pub t: f32,
}

impl Sample {
    /// `position` is in pixels of an axis with `len` pixels, measured between pixel centres.
    pub fn at(position: f32, len: usize) -> Self {
        let position = position.clamp(0.0, (len - 1) as f32);
        let from = position as usize;
        Self {
            from,
            to: (from + 1).min(len - 1),
            t: position - from as f32,
        }
    }

    /// The samples that stretch `src` pixels to `dst` pixels.
    pub fn axis(src: usize, dst: usize) -> Vec<Self> {
        let scale = src as f32 / dst as f32;
        (0..dst)
            .map(|i| Self::at((i as f32 + 0.5) * scale - 0.5, src))
            .collect()
    }
}

/// Reads the colour channels (B, G, R) between four pixels.
pub fn bilinear(pixel: impl Fn(usize, usize) -> [u8; 4], x: Sample, y: Sample) -> [f32; 3] {
    let corners = [
        (pixel(x.from, y.from), (1.0 - x.t) * (1.0 - y.t)),
        (pixel(x.to, y.from), x.t * (1.0 - y.t)),
        (pixel(x.from, y.to), (1.0 - x.t) * y.t),
        (pixel(x.to, y.to), x.t * y.t),
    ];
    std::array::from_fn(|c| {
        corners
            .iter()
            .map(|(px, weight)| f32::from(px[c]) * weight)
            .sum()
    })
}
