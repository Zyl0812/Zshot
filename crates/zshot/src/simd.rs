//! The few AVX2 operations the pixel loops need, behind safe wrappers. Sound because the whole
//! crate is built for x86-64-v3, see `.cargo/config.toml`.

use std::arch::x86_64::*;

#[cfg(not(target_feature = "avx2"))]
compile_error!("Zshot must be built with target-cpu=x86-64-v3");

#[derive(Clone, Copy)]
pub struct U8x32(__m256i);

impl U8x32 {
    pub fn splat(v: u8) -> Self {
        Self::load(&[v; 32])
    }

    #[inline(always)]
    pub fn load(bytes: &[u8; 32]) -> Self {
        Self(unsafe { _mm256_loadu_si256(bytes.as_ptr().cast()) })
    }

    #[inline(always)]
    pub fn store(self, out: &mut [u8; 32]) {
        unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), self.0) }
    }

    #[inline(always)]
    pub fn min(self, other: Self) -> Self {
        Self(unsafe { _mm256_min_epu8(self.0, other.0) })
    }

    #[inline(always)]
    pub fn wrapping_sub(self, other: Self) -> Self {
        Self(unsafe { _mm256_sub_epi8(self.0, other.0) })
    }

    /// Picks bytes by index within each 16-byte half.
    #[inline(always)]
    pub fn shuffle(self, indices: Self) -> Self {
        Self(unsafe { _mm256_shuffle_epi8(self.0, indices.0) })
    }

    /// The 32 bytes that end 4 bytes before the end of `prev ++ self`.
    #[inline(always)]
    pub fn delayed_by_4(self, prev: Self) -> Self {
        Self(unsafe {
            let middle = _mm256_permute2x128_si256::<0x21>(prev.0, self.0);
            _mm256_alignr_epi8::<12>(self.0, middle)
        })
    }

    /// Sum of `|a - b|` over all bytes.
    #[inline(always)]
    pub fn sad(self, other: Self) -> u64 {
        let lanes: [u64; 4] = unsafe { std::mem::transmute(_mm256_sad_epu8(self.0, other.0)) };
        lanes.iter().sum()
    }
}

#[derive(Clone, Copy)]
pub struct U8x16(__m128i);

impl U8x16 {
    pub fn splat(v: u8) -> Self {
        Self::load(&[v; 16])
    }

    #[inline(always)]
    pub fn load(bytes: &[u8; 16]) -> Self {
        Self(unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) })
    }

    #[inline(always)]
    pub fn store(self, out: &mut [u8; 16]) {
        unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), self.0) }
    }

    #[inline(always)]
    pub fn wrapping_sub(self, other: Self) -> Self {
        Self(unsafe { _mm_sub_epi8(self.0, other.0) })
    }

    #[inline(always)]
    pub fn shuffle(self, indices: Self) -> Self {
        Self(unsafe { _mm_shuffle_epi8(self.0, indices.0) })
    }

    /// The 16 bytes that end 4 bytes before the end of `prev ++ self`.
    #[inline(always)]
    pub fn delayed_by_4(self, prev: Self) -> Self {
        Self(unsafe { _mm_alignr_epi8::<12>(self.0, prev.0) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_and_sad_match_the_scalar_definition() {
        let a: [u8; 32] = std::array::from_fn(|i| i as u8 * 7);
        let b: [u8; 32] = std::array::from_fn(|i| 255 - i as u8 * 5);
        let mut out = [0; 32];
        U8x32::load(&b)
            .delayed_by_4(U8x32::load(&a))
            .store(&mut out);
        assert_eq!(out[..4], a[28..]);
        assert_eq!(out[4..], b[..28]);
        let expected: u64 = a
            .iter()
            .zip(&b)
            .map(|(x, y)| u64::from(x.abs_diff(*y)))
            .sum();
        assert_eq!(U8x32::load(&a).sad(U8x32::load(&b)), expected);
    }
}
