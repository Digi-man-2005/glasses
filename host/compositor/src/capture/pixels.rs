//! Pixel-format conversion for capture backends that deliver other layouts than BGRA (PipeWire does).
//! Pure, tested on every platform.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
    Rgb,
    Bgr,
}

impl PixelFormat {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Rgb | PixelFormat::Bgr => 3,
            _ => 4,
        }
    }
}

/// Convert one frame to tightly packed BGRA with opaque alpha for the formats without one. `stride` is the
/// source row length in bytes (0 = tightly packed). `None` when the buffer is too small for the picture.
pub fn to_bgra(fmt: PixelFormat, w: u32, h: u32, stride: usize, data: &[u8]) -> Option<Vec<u8>> {
    let (w, h) = (w as usize, h as usize);
    let bpp = fmt.bytes_per_pixel();
    let stride = if stride == 0 { w * bpp } else { stride };
    if w == 0 || h == 0 || stride < w * bpp || data.len() < stride * (h - 1) + w * bpp {
        return None;
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let row = &data[y * stride..y * stride + w * bpp];
        let dst = &mut out[y * w * 4..(y + 1) * w * 4];
        match fmt {
            PixelFormat::Bgra => dst.copy_from_slice(row),
            PixelFormat::Bgrx => {
                dst.copy_from_slice(row);
                dst.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            }
            PixelFormat::Rgba => row.chunks_exact(4).zip(dst.chunks_exact_mut(4)).for_each(|(s, d)| *d.first_chunk_mut::<4>().unwrap() = [s[2], s[1], s[0], s[3]]),
            PixelFormat::Rgbx => row.chunks_exact(4).zip(dst.chunks_exact_mut(4)).for_each(|(s, d)| *d.first_chunk_mut::<4>().unwrap() = [s[2], s[1], s[0], 255]),
            PixelFormat::Rgb => row.chunks_exact(3).zip(dst.chunks_exact_mut(4)).for_each(|(s, d)| *d.first_chunk_mut::<4>().unwrap() = [s[2], s[1], s[0], 255]),
            PixelFormat::Bgr => row.chunks_exact(3).zip(dst.chunks_exact_mut(4)).for_each(|(s, d)| *d.first_chunk_mut::<4>().unwrap() = [s[0], s[1], s[2], 255]),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_lands_as_bgra_with_opaque_alpha_when_it_has_none() {
        // one pixel: R=10 G=20 B=30
        assert_eq!(to_bgra(PixelFormat::Bgra, 1, 1, 0, &[30, 20, 10, 99]).unwrap(), [30, 20, 10, 99], "alpha kept when present");
        assert_eq!(to_bgra(PixelFormat::Bgrx, 1, 1, 0, &[30, 20, 10, 0]).unwrap(), [30, 20, 10, 255], "x channel becomes opaque");
        assert_eq!(to_bgra(PixelFormat::Rgba, 1, 1, 0, &[10, 20, 30, 77]).unwrap(), [30, 20, 10, 77]);
        assert_eq!(to_bgra(PixelFormat::Rgbx, 1, 1, 0, &[10, 20, 30, 0]).unwrap(), [30, 20, 10, 255]);
        assert_eq!(to_bgra(PixelFormat::Rgb, 1, 1, 0, &[10, 20, 30]).unwrap(), [30, 20, 10, 255]);
        assert_eq!(to_bgra(PixelFormat::Bgr, 1, 1, 0, &[30, 20, 10]).unwrap(), [30, 20, 10, 255]);
    }

    #[test]
    fn stride_padding_is_skipped_and_short_buffers_are_refused() {
        // 2x2 BGRx with a stride of 12 bytes (4 bytes of padding per row)
        let src: Vec<u8> = vec![1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, 7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9];
        let out = to_bgra(PixelFormat::Bgrx, 2, 2, 12, &src).unwrap();
        assert_eq!(out, [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]);
        // the last row may lack its padding
        assert!(to_bgra(PixelFormat::Bgrx, 2, 2, 12, &src[..20]).is_some());
        assert!(to_bgra(PixelFormat::Bgrx, 2, 2, 12, &src[..19]).is_none());
        assert!(to_bgra(PixelFormat::Bgrx, 0, 2, 0, &src).is_none());
        assert!(to_bgra(PixelFormat::Bgrx, 2, 2, 4, &src).is_none(), "a stride shorter than a row is nonsense");
    }
}
