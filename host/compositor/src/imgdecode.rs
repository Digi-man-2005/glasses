//! Card images: decode PNG or JPEG bytes (from the API's base64) to RGBA, and shrink them to fit.

use std::io::Cursor;

pub const MAX_DIM: u32 = 4096;

#[derive(Debug, thiserror::Error)]
pub enum ImgError {
    #[error("unsupported image format (PNG and JPEG are supported)")]
    Format,
    #[error("image is {0}x{1}; the limit is {MAX_DIM}x{MAX_DIM}")]
    TooLarge(u32, u32),
    #[error("cannot decode image: {0}")]
    Decode(String),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

pub fn decode(bytes: &[u8]) -> Result<Rgba, ImgError> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        decode_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        decode_jpeg(bytes)
    } else {
        Err(ImgError::Format)
    }
}

fn decode_png(bytes: &[u8]) -> Result<Rgba, ImgError> {
    let mut dec = png::Decoder::new(Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().map_err(|e| ImgError::Decode(e.to_string()))?;
    let (w, h) = (r.info().width, r.info().height);
    if w > MAX_DIM || h > MAX_DIM {
        return Err(ImgError::TooLarge(w, h));
    }
    let mut buf = vec![0u8; r.output_buffer_size().ok_or_else(|| ImgError::Decode("image too large".into()))?];
    let info = r.next_frame(&mut buf).map_err(|e| ImgError::Decode(e.to_string()))?;
    let data = &buf[..info.buffer_size()];
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(data),
        png::ColorType::Rgb => data.chunks_exact(3).for_each(|p| rgba.extend_from_slice(&[p[0], p[1], p[2], 255])),
        png::ColorType::Grayscale => data.iter().for_each(|&g| rgba.extend_from_slice(&[g, g, g, 255])),
        png::ColorType::GrayscaleAlpha => data.chunks_exact(2).for_each(|p| rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]])),
        png::ColorType::Indexed => return Err(ImgError::Decode("indexed colour was not expanded".into())),
    }
    Ok(Rgba { w, h, rgba })
}

fn decode_jpeg(bytes: &[u8]) -> Result<Rgba, ImgError> {
    let mut d = jpeg_decoder::Decoder::new(Cursor::new(bytes));
    d.read_info().map_err(|e| ImgError::Decode(e.to_string()))?;
    let info = d.info().ok_or_else(|| ImgError::Decode("no image info".into()))?;
    let (w, h) = (info.width as u32, info.height as u32);
    if w > MAX_DIM || h > MAX_DIM {
        return Err(ImgError::TooLarge(w, h));
    }
    let px = d.decode().map_err(|e| ImgError::Decode(e.to_string()))?;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => px.chunks_exact(3).for_each(|p| rgba.extend_from_slice(&[p[0], p[1], p[2], 255])),
        jpeg_decoder::PixelFormat::L8 => px.iter().for_each(|&g| rgba.extend_from_slice(&[g, g, g, 255])),
        jpeg_decoder::PixelFormat::L16 => px.chunks_exact(2).for_each(|p| rgba.extend_from_slice(&[p[0], p[0], p[0], 255])),
        jpeg_decoder::PixelFormat::CMYK32 => px.chunks_exact(4).for_each(|p| {
            let k = p[3] as u32;
            rgba.extend_from_slice(&[(p[0] as u32 * k / 255) as u8, (p[1] as u32 * k / 255) as u8, (p[2] as u32 * k / 255) as u8, 255])
        }),
    }
    Ok(Rgba { w, h, rgba })
}

/// Box-filter downscale to fit inside `max_w` x `max_h`, keeping the aspect ratio. Never upscales.
pub fn fit_within(img: &Rgba, max_w: u32, max_h: u32) -> Rgba {
    if img.w == 0 || img.h == 0 || (img.w <= max_w && img.h <= max_h) {
        return img.clone();
    }
    let s = (max_w as f64 / img.w as f64).min(max_h as f64 / img.h as f64);
    let (nw, nh) = (((img.w as f64 * s).round() as u32).max(1), ((img.h as f64 * s).round() as u32).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let (y0, y1) = ((y as u64 * img.h as u64 / nh as u64) as u32, (((y + 1) as u64 * img.h as u64 + nh as u64 - 1) / nh as u64).min(img.h as u64) as u32);
        for x in 0..nw {
            let (x0, x1) = ((x as u64 * img.w as u64 / nw as u64) as u32, (((x + 1) as u64 * img.w as u64 + nw as u64 - 1) / nw as u64).min(img.w as u64) as u32);
            let (mut acc, mut n) = ([0u64; 4], 0u64);
            for yy in y0..y1.max(y0 + 1) {
                for xx in x0..x1.max(x0 + 1) {
                    let i = ((yy.min(img.h - 1) * img.w + xx.min(img.w - 1)) * 4) as usize;
                    // weight colour by alpha so transparent pixels do not darken edges
                    let a = img.rgba[i + 3] as u64;
                    acc[0] += img.rgba[i] as u64 * a;
                    acc[1] += img.rgba[i + 1] as u64 * a;
                    acc[2] += img.rgba[i + 2] as u64 * a;
                    acc[3] += a;
                    n += 1;
                }
            }
            let o = ((y * nw + x) * 4) as usize;
            if acc[3] > 0 {
                out[o] = (acc[0] / acc[3]) as u8;
                out[o + 1] = (acc[1] / acc[3]) as u8;
                out[o + 2] = (acc[2] / acc[3]) as u8;
            }
            out[o + 3] = (acc[3] / n.max(1)) as u8;
        }
    }
    Rgba { w: nw, h: nh, rgba: out }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = include_bytes!("../tests/data/sample.png");
    const JPG: &[u8] = include_bytes!("../tests/data/sample.jpg");

    #[test]
    fn decodes_png_exactly() {
        let i = decode(PNG).unwrap();
        assert_eq!((i.w, i.h), (32, 20));
        let px = |x: u32, y: u32| {
            let o = ((y * 32 + x) * 4) as usize;
            [i.rgba[o], i.rgba[o + 1], i.rgba[o + 2], i.rgba[o + 3]]
        };
        assert_eq!(px(0, 0), [255, 0, 0, 255], "left half red");
        assert_eq!(px(31, 0), [0, 0, 255, 255], "right half blue");
        assert_eq!(px(0, 19), [255, 255, 0, 255], "bottom row has full green");
    }

    #[test]
    fn decodes_jpeg_approximately() {
        let i = decode(JPG).unwrap();
        assert_eq!((i.w, i.h), (32, 20));
        let px = |x: u32, y: u32| {
            let o = ((y * 32 + x) * 4) as usize;
            [i.rgba[o] as i32, i.rgba[o + 1] as i32, i.rgba[o + 2] as i32]
        };
        let l = px(4, 10);
        let r = px(27, 10);
        assert!(l[0] > 200 && l[2] < 60, "left is red-ish: {l:?}");
        assert!(r[2] > 200 && r[0] < 60, "right is blue-ish: {r:?}");
        assert!(px(4, 19)[1] > px(4, 0)[1] + 100, "green gradient survives");
    }

    #[test]
    fn rejects_unknown_truncated_and_oversized_data() {
        assert!(matches!(decode(b"GIF89a....."), Err(ImgError::Format)));
        assert!(matches!(decode(b""), Err(ImgError::Format)));
        assert!(matches!(decode(&PNG[..40]), Err(ImgError::Decode(_))));
        assert!(matches!(decode(&JPG[..60]), Err(ImgError::Decode(_))));
        // a PNG header claiming a huge image is refused before allocating it
        let mut big = PNG.to_vec();
        big[16..20].copy_from_slice(&60000u32.to_be_bytes());
        assert!(decode(&big).is_err());
    }

    #[test]
    fn decodes_other_png_colour_types() {
        let enc = |color: png::ColorType, data: &[u8]| {
            let mut v = Vec::new();
            let mut e = png::Encoder::new(&mut v, 2, 1);
            e.set_color(color);
            e.set_depth(png::BitDepth::Eight);
            e.write_header().unwrap().write_image_data(data).unwrap();
            v
        };
        let g = decode(&enc(png::ColorType::Grayscale, &[10, 200])).unwrap();
        assert_eq!(&g.rgba[..8], &[10, 10, 10, 255, 200, 200, 200, 255]);
        let ga = decode(&enc(png::ColorType::GrayscaleAlpha, &[10, 128, 200, 255])).unwrap();
        assert_eq!(&ga.rgba[..8], &[10, 10, 10, 128, 200, 200, 200, 255]);
        let rgba = decode(&enc(png::ColorType::Rgba, &[1, 2, 3, 4, 5, 6, 7, 8])).unwrap();
        assert_eq!(rgba.rgba, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn fit_within_downscales_keeps_aspect_and_never_upscales() {
        let i = decode(PNG).unwrap();
        let small = fit_within(&i, 16, 16);
        assert_eq!((small.w, small.h), (16, 10));
        let same = fit_within(&i, 100, 100);
        assert_eq!((same.w, same.h), (32, 20));
        assert_eq!(same, i);
        // average colour of a 2x2 block is preserved (box filter)
        let half = Rgba { w: 2, h: 2, rgba: vec![0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255] };
        let one = fit_within(&half, 1, 1);
        assert_eq!((one.w, one.h), (1, 1));
        assert!((one.rgba[0] as i32 - 127).abs() <= 1);
    }

    #[test]
    fn transparent_pixels_do_not_darken_edges() {
        let img = Rgba { w: 2, h: 1, rgba: vec![200, 100, 50, 255, 0, 0, 0, 0] };
        let one = fit_within(&img, 1, 1);
        assert_eq!(&one.rgba[..3], &[200, 100, 50], "colour is alpha-weighted");
        assert!((one.rgba[3] as i32 - 127).abs() <= 1);
    }
}
