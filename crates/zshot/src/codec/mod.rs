//! PNG encoding + CF_DIB clipboard. Used by overlay confirm and --once-capture.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};

use crate::error::{Error, Result};

/// Tuned for speed over size: on a 4K desktop this is ~5x faster than the WIC
/// encoder it replaced for ~16% more bytes.
pub fn encode_png_bgra(pixels: &[u8], width: u32, height: u32, stride: u32) -> Result<Vec<u8>> {
    let (w, h, stride) = (width as usize, height as usize, stride as usize);
    if w == 0 || h == 0 || stride < w * 4 || pixels.len() < (h - 1) * stride + w * 4 {
        return Err(Error::new("PNG input bitmap is invalid"));
    }
    let rows = || (0..h).flat_map(|y| pixels[y * stride..][..w * 4].as_chunks::<4>().0);

    // Screenshots are opaque, and dropping the constant channel is a quarter less
    // data to filter and compress. Pins with gaps do carry alpha and must keep it.
    let opaque = rows().all(|p| p[3] == 255);
    let (color, data) = if opaque {
        let mut rgb = Vec::with_capacity(w * h * 3);
        rows().for_each(|p| rgb.extend_from_slice(&[p[2], p[1], p[0]]));
        (png::ColorType::Rgb, rgb)
    } else {
        let mut rgba = Vec::with_capacity(w * h * 4);
        rows().for_each(|p| rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]));
        (png::ColorType::Rgba, rgba)
    };

    let fail = |e: png::EncodingError| Error::new(format!("PNG encode failed: {e}"));
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_filter(png::Filter::Adaptive);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header().map_err(fail)?;
    writer.write_image_data(&data).map_err(fail)?;
    writer.finish().map_err(fail)?;
    Ok(out)
}

pub fn write_png_file(
    path: &Path,
    pixels: &[u8],
    width: u32,
    height: u32,
    stride: u32,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = encode_png_bgra(pixels, width, height, stride)?;
    let mut f = File::create(path)?;
    f.write_all(&bytes)?;
    Ok(())
}

pub fn set_clipboard_dib(pixels: &[u8], width: u32, height: u32, stride: u32) -> Result<()> {
    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let packed_stride = width * 4;
    let image_size = (packed_stride * height) as usize;
    let total = header_size + image_size;
    unsafe {
        let hg = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total)?;
        let ptr = GlobalLock(hg) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hg));
            return Err(Error::new("GlobalLock failed for DIB"));
        }
        let header = ptr as *mut BITMAPINFOHEADER;
        (*header).biSize = header_size as u32;
        (*header).biWidth = width as i32;
        // Bottom-up, not top-down: Windows' on-demand CF_DIB -> CF_BITMAP
        // synthesis fails for negative-height DIBs, and most paste targets
        // (WeChat, GDI+ apps) ask for exactly that format.
        (*header).biHeight = height as i32;
        (*header).biPlanes = 1;
        (*header).biBitCount = 32;
        (*header).biCompression = BI_RGB.0;
        (*header).biSizeImage = image_size as u32;
        let dest = ptr.add(header_size);
        for y in 0..height as usize {
            let src = (height as usize - 1 - y) * stride as usize;
            let dst = y * packed_stride as usize;
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr().add(src),
                dest.add(dst),
                packed_stride as usize,
            );
        }
        let _ = GlobalUnlock(hg);

        if let Err(e) = OpenClipboard(Some(HWND::default())) {
            let _ = GlobalFree(Some(hg));
            return Err(e.into());
        }
        let _ = EmptyClipboard();
        let handed_over = SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(hg.0)));
        // Close before reporting: an early return here would leave the whole
        // system's clipboard locked by this process.
        let _ = CloseClipboard();
        match handed_over {
            // On success the clipboard owns the block; freeing it would be a
            // double free.
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = GlobalFree(Some(hg));
                Err(e.into())
            }
        }
    }
}

/// Copies OCR / translation output. Mirrors `set_clipboard_dib`, including its
/// close-before-reporting rule.
pub fn set_clipboard_text(text: &str) -> Result<()> {
    let mut utf16: Vec<u16> = text.encode_utf16().collect();
    utf16.push(0);
    unsafe {
        let hg = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, utf16.len() * 2)?;
        let ptr = GlobalLock(hg) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hg));
            return Err(Error::new("GlobalLock failed for text"));
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
        let _ = GlobalUnlock(hg);

        if let Err(e) = OpenClipboard(Some(HWND::default())) {
            let _ = GlobalFree(Some(hg));
            return Err(e.into());
        }
        let _ = EmptyClipboard();
        let handed_over = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hg.0)));
        let _ = CloseClipboard();
        match handed_over {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = GlobalFree(Some(hg));
                Err(e.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIG: &[u8] = &[137, 80, 78, 71, 13, 10, 26, 10];

    #[test]
    fn encode_png_has_signature_and_iend() {
        let pixels: Vec<u8> = vec![
            0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
        ];
        let bytes = encode_png_bgra(&pixels, 2, 2, 8).expect("png");
        assert_eq!(&bytes[..8], SIG, "missing PNG signature");
        assert!(bytes.windows(4).any(|w| w == b"IEND"));
        assert!(bytes.len() > 32);
    }

    /// Decoded back, the file must hold the source pixels: padding skipped,
    /// channels in RGB order, and alpha kept only when something uses it.
    #[test]
    fn encode_png_round_trips_through_padding_and_alpha() {
        // 2x2 BGRA with 4 bytes of row padding.
        let mut px = vec![
            1, 2, 3, 255, 4, 5, 6, 255, 99, 99, 99, 99, //
            7, 8, 9, 255, 10, 11, 12, 255, 99, 99, 99, 99,
        ];
        let decode = |px: &[u8]| {
            let bytes = encode_png_bgra(px, 2, 2, 12).expect("png");
            image::load_from_memory(&bytes).expect("decodes")
        };
        let opaque = decode(&px);
        assert_eq!(opaque.color(), image::ColorType::Rgb8);
        assert_eq!(
            opaque.to_rgb8().into_raw(),
            [3, 2, 1, 6, 5, 4, 9, 8, 7, 12, 11, 10]
        );

        px[3] = 0;
        let alpha = decode(&px);
        assert_eq!(alpha.color(), image::ColorType::Rgba8);
        assert_eq!(alpha.to_rgba8().get_pixel(0, 0).0, [3, 2, 1, 0]);
        assert_eq!(alpha.to_rgba8().get_pixel(1, 1).0, [12, 11, 10, 255]);
    }

    #[test]
    fn encode_png_rejects_bad_buffers() {
        assert!(encode_png_bgra(&[0; 4], 2, 2, 8).is_err());
        assert!(encode_png_bgra(&[], 0, 0, 0).is_err());
        assert!(encode_png_bgra(&[0; 16], 2, 2, 4).is_err());
    }

    /// Diagnosis for 'copy-only pastes nothing': the DIB must come back out
    /// of the clipboard with the same pixels.
    #[test]
    fn clipboard_dib_round_trip() {
        use windows::Win32::System::DataExchange::{
            CloseClipboard, GetClipboardData, OpenClipboard,
        };
        use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

        let pixels: Vec<u8> = vec![1, 2, 3, 255, 5, 6, 7, 255, 9, 10, 11, 255, 13, 14, 15, 255];
        set_clipboard_dib(&pixels, 2, 2, 8).expect("set_clipboard_dib");

        unsafe {
            OpenClipboard(Some(HWND::default())).expect("OpenClipboard");
            let h = GetClipboardData(CF_DIB.0 as u32).expect("GetClipboardData(CF_DIB)");
            let h = windows::Win32::Foundation::HGLOBAL(h.0 as *mut _);
            let size = GlobalSize(h);
            let ptr = GlobalLock(h) as *const u8;
            assert!(!ptr.is_null());
            let data = std::slice::from_raw_parts(ptr, size);
            let header = &*(data.as_ptr() as *const BITMAPINFOHEADER);
            assert_eq!(header.biWidth, 2);
            assert_eq!(header.biHeight, 2, "bottom-up DIB");
            let image = &data[std::mem::size_of::<BITMAPINFOHEADER>()..];
            // Bottom-up: the first stored row is the last source row.
            assert_eq!(
                image,
                &[9, 10, 11, 255, 13, 14, 15, 255, 1, 2, 3, 255, 5, 6, 7, 255]
            );
            let _ = GlobalUnlock(h);
            let _ = CloseClipboard();
        }
    }
}
