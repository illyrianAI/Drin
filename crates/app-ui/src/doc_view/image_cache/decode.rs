//! Size checks here apply to the final four-channel output as well as the source format.
use super::{Kind, MAX_DECODE_BYTES};
use doc_codecs::pdf_doc::PdfJpegColor;
use egui::{Color32, ColorImage};

use app_shell::MAX_TEXTURE_SIDE as MAX_DIM;

const MAX_JPEG_SIDE: usize = 16_384;
const MAX_JPEG_PIXELS: usize = 64_000_000;
const DOWNSAMPLE_MAX_SIDE: usize = 2048;
const DOWNSAMPLE_MAX_RGBA: usize = 16 * 1024 * 1024;

fn rgba_bytes(width: usize, height: usize) -> Option<usize> {
    if !(1..=MAX_DIM).contains(&width) || !(1..=MAX_DIM).contains(&height) {
        return None;
    }
    width.checked_mul(height)?.checked_mul(4).filter(|n| *n <= MAX_DECODE_BYTES)
}

pub(super) fn decode(kind: Kind, bytes: &[u8], admit: impl FnOnce(usize, usize, usize) -> bool) -> Option<ColorImage> {
    if let Kind::Raw(w, h) = kind {
        let size = [w as usize, h as usize];
        let end = rgba_bytes(size[0], size[1])?;
        let input = bytes.get(..end)?;
        return admit(size[0], size[1], end).then(|| ColorImage::from_rgba_unmultiplied(size, input));
    }
    if let Kind::Gray(w, h) = kind {
        let size = [w as usize, h as usize];
        let end = rgba_bytes(size[0], size[1])?;
        let pixels_count = size[0].checked_mul(size[1])?;
        let input = bytes.get(..pixels_count)?;
        return admit(size[0], size[1], end).then(|| ColorImage::from_gray(size, input));
    }
    if let Kind::Indexed(w, h) = kind {
        let size = [w as usize, h as usize];
        let end = rgba_bytes(size[0], size[1])?;
        let pal_len = usize::from(u16::from_le_bytes([*bytes.first()?, *bytes.get(1)?]));
        let pal = bytes.get(2..2 + pal_len)?;
        let pixels_count = size[0].checked_mul(size[1])?;
        let indices = bytes.get(2 + pal_len..2 + pal_len + pixels_count)?;
        if !admit(size[0], size[1], end) {
            return None;
        }
        let mut rgba = Vec::with_capacity(end);
        for &idx in indices {
            let pi = usize::from(idx) * 3;
            let (r, g, b) = if pi + 2 < pal.len() { (pal[pi], pal[pi + 1], pal[pi + 2]) } else { (0, 0, 0) };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        return Some(ColorImage::from_rgba_unmultiplied(size, &rgba));
    }
    if let Kind::Jpeg(color) = kind {
        if bytes.is_empty() || bytes.len() > MAX_DECODE_BYTES {
            return None;
        }
        return decode_jpeg(bytes, color, false, admit);
    }
    if let Kind::JpegMasked(color) = kind {
        if bytes.len() < 12 {
            return None;
        }
        let jlen = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let aw = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let ah = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let jpeg = bytes.get(12..12usize.checked_add(jlen)?)?;
        let alpha_len = aw.checked_mul(ah)?;
        let alpha = bytes.get(12 + jlen..12 + jlen + alpha_len)?;
        let mut img = decode_jpeg(jpeg, color, false, admit)?;
        let [w, h] = img.size;
        if aw > 0 && ah > 0 && w > 0 && h > 0 {
            for y in 0..h {
                let sy = (y * ah) / h;
                for x in 0..w {
                    let sx = (x * aw) / w;
                    let a = alpha[sy * aw + sx];
                    let px = &mut img.pixels[y * w + x];
                    let [r, g, b, _] = px.to_srgba_unmultiplied();
                    *px = Color32::from_rgba_unmultiplied(r, g, b, a);
                }
            }
        }
        return Some(img);
    }
    if bytes.is_empty() || bytes.len() > MAX_DECODE_BYTES {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes, admit)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        // Standalone non-PDF CMYK/YCCK JPEGs follow Adobe's inverted CMYK convention.
        decode_jpeg(bytes, PdfJpegColor::Normal, true, admit)
    } else if bytes.starts_with(b"BM") {
        decode_bmp(bytes, admit)
    } else {
        None
    }
}

// Keep tiny icons immediate. Compressed length alone cannot limit decoded work.
pub(super) fn tiny(kind: Kind, bytes: &[u8]) -> bool {
    if bytes.len() > 4096 {
        return false;
    }
    match kind {
        Kind::Raw(_, _) | Kind::Gray(_, _) | Kind::Indexed(_, _) => true,
        Kind::Encoded if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 => {
            let side = |i| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
            side(16) <= 32 && side(20) <= 32
        }
        Kind::Encoded | Kind::Jpeg(_) if bytes.starts_with(&[0xff, 0xd8, 0xff]) => {
            let options = zune_jpeg::zune_core::options::DecoderOptions::default().set_max_width(32).set_max_height(32);
            let mut decoder = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), options);
            decoder.decode_headers().is_ok() && decoder.dimensions().is_some_and(|(w, h)| w <= 32 && h <= 32)
        }
        Kind::Encoded | Kind::Jpeg(_) | Kind::JpegMasked(_) | Kind::Lazy => false,
    }
}

fn decode_png(bytes: &[u8], admit: impl FnOnce(usize, usize, usize) -> bool) -> Option<ColorImage> {
    let mut decoder =
        png::Decoder::new_with_limits(std::io::Cursor::new(bytes), png::Limits { bytes: MAX_DECODE_BYTES });
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let (w, h) = (info.width as usize, info.height as usize);
    let count = rgba_bytes(w, h)? / 4;
    let buf_size = reader.output_buffer_size()?;
    if buf_size > MAX_DECODE_BYTES || !admit(w, h, count * 4) {
        return None;
    }
    let mut buf = vec![0u8; buf_size];
    let frame = reader.next_frame(&mut buf).ok()?;
    // Reject an APNG subframe with dimensions different from the canvas.
    if frame.width as usize != w || frame.height as usize != h {
        return None;
    }
    let src = buf.get(..frame.buffer_size())?;
    let size = [w, h];
    let image = match frame.color_type {
        png::ColorType::Rgba if src.len() == count * 4 => ColorImage::from_rgba_unmultiplied(size, src),
        png::ColorType::Rgb if src.len() == count * 3 => ColorImage::from_rgb(size, src),
        png::ColorType::GrayscaleAlpha if src.len() == count * 2 => ColorImage::new(
            size,
            src.as_chunks::<2>().0.iter().map(|&[g, a]| Color32::from_rgba_unmultiplied(g, g, g, a)).collect(),
        ),
        png::ColorType::Grayscale if src.len() == count => ColorImage::from_gray(size, src),
        _ => return None,
    };
    Some(image)
}

#[derive(Clone, Copy)]
enum PixelTransform {
    Identity,
    Invert,
    Separation([u8; 3]),
}

#[inline]
fn apply_pixel_transform(r: u8, g: u8, b: u8, xform: PixelTransform) -> Color32 {
    match xform {
        PixelTransform::Identity => Color32::from_rgb(r, g, b),
        PixelTransform::Invert => Color32::from_rgb(255 - r, 255 - g, 255 - b),
        PixelTransform::Separation(ink) => {
            let t = u16::from(r);
            let inv = 255 - t;
            let mix = |ch: u8| ((inv * 255 + t * u16::from(ch) + 127) / 255) as u8;
            Color32::from_rgb(mix(ink[0]), mix(ink[1]), mix(ink[2]))
        }
    }
}

#[inline]
fn ycck_to_cmyk(y: u8, cb: u8, cr: u8, k: u8) -> [u8; 4] {
    let yf = f32::from(y);
    let cbf = f32::from(cb) - 128.0;
    let crf = f32::from(cr) - 128.0;
    let r = (yf + 1.402 * crf).clamp(0.0, 255.0).round() as u8;
    let g = (yf - 0.344_136 * cbf - 0.714_136 * crf).clamp(0.0, 255.0).round() as u8;
    let b = (yf + 1.772 * cbf).clamp(0.0, 255.0).round() as u8;
    [255 - r, 255 - g, 255 - b, k]
}

#[inline]
fn cmyk_ink_to_color32(c: u8, m: u8, y: u8, k: u8) -> Color32 {
    let ik = 255u16 - u16::from(k);
    let r = ((255u16 - u16::from(c)) * ik + 127) / 255;
    let g = ((255u16 - u16::from(m)) * ik + 127) / 255;
    let b = ((255u16 - u16::from(y)) * ik + 127) / 255;
    Color32::from_rgb(r as u8, g as u8, b as u8)
}

fn target_jpeg_size(w: usize, h: usize) -> Option<(usize, usize)> {
    if w == 0 || h == 0 || w > MAX_JPEG_SIDE || h > MAX_JPEG_SIDE {
        return None;
    }
    let pixels = w.checked_mul(h)?;
    if pixels > MAX_JPEG_PIXELS {
        return None;
    }
    if let Some(bytes) = rgba_bytes(w, h) {
        if bytes <= DOWNSAMPLE_MAX_RGBA {
            return Some((w, h));
        }
    }
    let by_side = DOWNSAMPLE_MAX_SIDE as f64 / (w.max(h) as f64);
    let by_area = ((DOWNSAMPLE_MAX_RGBA / 4) as f64 / pixels as f64).sqrt();
    let scale = by_side.min(by_area).min(1.0);
    let out_w = ((w as f64 * scale).round() as usize).clamp(1, MAX_DIM);
    let out_h = ((h as f64 * scale).round() as usize).clamp(1, MAX_DIM);
    rgba_bytes(out_w, out_h)?;
    Some((out_w, out_h))
}

#[allow(clippy::too_many_arguments)]
fn downsample_rows_into(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    stride_ch: usize,
    out_w: usize,
    out_h: usize,
    y_start: usize,
    x_ranges: &[(usize, usize)],
    xform: PixelTransform,
    dst: &mut [Color32],
) {
    let row_stride = src_w * stride_ch;
    for (local_y, out_row) in dst.chunks_exact_mut(out_w).enumerate() {
        let oy = y_start + local_y;
        let sy0 = (oy * src_h) / out_h;
        let sy1 = (((oy + 1) * src_h) / out_h).max(sy0 + 1).min(src_h);
        let dy = (sy1 - sy0) as u32;
        if stride_ch == 1 {
            for (&(sx0, sx1), slot) in x_ranges.iter().zip(out_row.iter_mut()) {
                let count = dy * (sx1 - sx0) as u32;
                let mut sum = 0u32;
                for sy in sy0..sy1 {
                    let row = &src[sy * src_w + sx0..sy * src_w + sx1];
                    for &v in row {
                        sum += u32::from(v);
                    }
                }
                let g = (sum / count) as u8;
                *slot = apply_pixel_transform(g, g, g, xform);
            }
        } else if stride_ch == 3 {
            for (&(sx0, sx1), slot) in x_ranges.iter().zip(out_row.iter_mut()) {
                let count = dy * (sx1 - sx0) as u32;
                let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
                for sy in sy0..sy1 {
                    let row = &src[sy * row_stride + sx0 * 3..sy * row_stride + sx1 * 3];
                    for &[r, g, b] in row.as_chunks::<3>().0 {
                        sr += u32::from(r);
                        sg += u32::from(g);
                        sb += u32::from(b);
                    }
                }
                *slot = apply_pixel_transform((sr / count) as u8, (sg / count) as u8, (sb / count) as u8, xform);
            }
        } else {
            for (&(sx0, sx1), slot) in x_ranges.iter().zip(out_row.iter_mut()) {
                let count = dy * (sx1 - sx0) as u32;
                let (mut sc, mut sm, mut sy_ch, mut sk) = (0u32, 0u32, 0u32, 0u32);
                for sy in sy0..sy1 {
                    let row = &src[sy * row_stride + sx0 * 4..sy * row_stride + sx1 * 4];
                    for &[c, m, y, k] in row.as_chunks::<4>().0 {
                        sc += u32::from(c);
                        sm += u32::from(m);
                        sy_ch += u32::from(y);
                        sk += u32::from(k);
                    }
                }
                *slot = cmyk_ink_to_color32(
                    (sc / count) as u8,
                    (sm / count) as u8,
                    (sy_ch / count) as u8,
                    (sk / count) as u8,
                );
            }
        }
    }
}

fn box_downsample(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    stride_ch: usize,
    out_w: usize,
    out_h: usize,
    xform: PixelTransform,
) -> ColorImage {
    let x_ranges: Vec<(usize, usize)> = (0..out_w)
        .map(|ox| {
            let sx0 = (ox * src_w) / out_w;
            let sx1 = (((ox + 1) * src_w) / out_w).max(sx0 + 1).min(src_w);
            (sx0, sx1)
        })
        .collect();
    let mut pixels = vec![Color32::TRANSPARENT; out_w * out_h];
    let max_threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let workers = if src_w.saturating_mul(src_h) >= 2_000_000 { (out_h / 256).clamp(1, max_threads) } else { 1 };
    if workers <= 1 {
        downsample_rows_into(src, src_w, src_h, stride_ch, out_w, out_h, 0, &x_ranges, xform, &mut pixels);
    } else {
        let rows_per_worker = out_h.div_ceil(workers);
        std::thread::scope(|s| {
            let mut rest = pixels.as_mut_slice();
            let mut y_start = 0usize;
            while !rest.is_empty() {
                let rows = rows_per_worker.min(out_h - y_start);
                let (band, tail) = rest.split_at_mut(rows * out_w);
                rest = tail;
                let ys = y_start;
                let xr = &x_ranges;
                s.spawn(move || {
                    downsample_rows_into(src, src_w, src_h, stride_ch, out_w, out_h, ys, xr, xform, band);
                });
                y_start += rows;
            }
        });
    }
    ColorImage::new([out_w, out_h], pixels)
}

fn decode_jpeg(
    bytes: &[u8],
    color: PdfJpegColor,
    adobe_cmyk_default: bool,
    admit: impl FnOnce(usize, usize, usize) -> bool,
) -> Option<ColorImage> {
    use zune_jpeg::zune_core::colorspace::ColorSpace as ZCs;
    let probe_opts = zune_jpeg::zune_core::options::DecoderOptions::default()
        .set_max_width(MAX_JPEG_SIDE)
        .set_max_height(MAX_JPEG_SIDE);
    let mut probe = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), probe_opts);
    probe.decode_headers().ok()?;
    let (w, h) = probe.dimensions()?;
    let (out_w, out_h) = target_jpeg_size(w, h)?;
    let expected = rgba_bytes(out_w, out_h)?;
    if !admit(out_w, out_h, expected) {
        return None;
    }
    let in_cs = probe.input_colorspace();
    let is_cmyk = matches!(in_cs, Some(ZCs::CMYK));
    let is_ycck = matches!(in_cs, Some(ZCs::YCCK));
    let is_luma = matches!(in_cs, Some(ZCs::Luma));
    let needs_downsample = out_w < w || out_h < h;

    // Decode 4-channel CMYK / YCCK JPEGs directly to raw 4-channel samples (bypassing zune-jpeg's
    // buggy CMYK/YCCK -> RGBA stride converter) and apply PDF `/Decode` polarity in CMYK space.
    if is_cmyk || is_ycck {
        let raw_cs = if is_ycck { ZCs::YCCK } else { ZCs::CMYK };
        let opts = zune_jpeg::zune_core::options::DecoderOptions::default()
            .set_max_width(MAX_JPEG_SIDE)
            .set_max_height(MAX_JPEG_SIDE)
            .jpeg_set_out_colorspace(raw_cs);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), opts);
        let mut raw = decoder.decode().ok()?;
        let raw_len = raw.len();
        let pixel_count = w.checked_mul(h)?;
        let need = pixel_count.checked_mul(4)?;
        if raw_len < need {
            return None;
        }
        let invert_cmyk =
            if adobe_cmyk_default { color != PdfJpegColor::Invert } else { color == PdfJpegColor::Invert };
        let slice = &mut raw[..need];
        if is_ycck {
            for px in slice.as_chunks_mut::<4>().0 {
                let mut cmyk = ycck_to_cmyk(px[0], px[1], px[2], px[3]);
                if invert_cmyk {
                    cmyk = [255 - cmyk[0], 255 - cmyk[1], 255 - cmyk[2], 255 - cmyk[3]];
                }
                *px = cmyk;
            }
        } else if invert_cmyk {
            for ch in slice.iter_mut() {
                *ch = 255 - *ch;
            }
        }
        let img = if needs_downsample {
            box_downsample(slice, w, h, 4, out_w, out_h, PixelTransform::Identity)
        } else {
            let mut pixels = Vec::with_capacity(pixel_count);
            for &[c, m, y, k] in slice.as_chunks::<4>().0 {
                pixels.push(cmyk_ink_to_color32(c, m, y, k));
            }
            ColorImage::new([w, h], pixels)
        };
        drop(raw);
        if raw_len > 256 * 1024 {
            memtrim::after_work(raw_len);
        }
        return Some(img);
    }

    let xform = match color {
        PdfJpegColor::Invert => PixelTransform::Invert,
        PdfJpegColor::Separation(ink) => PixelTransform::Separation(ink),
        PdfJpegColor::Normal => PixelTransform::Identity,
    };

    if needs_downsample {
        let (out_cs, stride_ch) = if is_luma { (ZCs::Luma, 1usize) } else { (ZCs::RGB, 3usize) };
        let opts = zune_jpeg::zune_core::options::DecoderOptions::default()
            .set_max_width(MAX_JPEG_SIDE)
            .set_max_height(MAX_JPEG_SIDE)
            .jpeg_set_out_colorspace(out_cs);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), opts);
        let raw = decoder.decode().ok()?;
        let raw_len = raw.len();
        if raw_len < w.checked_mul(h)?.checked_mul(stride_ch)? {
            return None;
        }
        let img = box_downsample(&raw, w, h, stride_ch, out_w, out_h, xform);
        drop(raw);
        memtrim::after_work(raw_len);
        return Some(img);
    }

    let opts = zune_jpeg::zune_core::options::DecoderOptions::default()
        .set_max_width(MAX_DIM)
        .set_max_height(MAX_DIM)
        .jpeg_set_out_colorspace(ZCs::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), opts);
    let mut pixels = decoder.decode().ok()?;
    let slice = pixels.get_mut(..expected)?;
    match xform {
        PixelTransform::Identity => {}
        PixelTransform::Invert => {
            for px in slice.as_chunks_mut::<4>().0 {
                px[0] = 255 - px[0];
                px[1] = 255 - px[1];
                px[2] = 255 - px[2];
            }
        }
        PixelTransform::Separation(ink) => {
            for px in slice.as_chunks_mut::<4>().0 {
                let c = apply_pixel_transform(px[0], px[1], px[2], PixelTransform::Separation(ink));
                px[0] = c.r();
                px[1] = c.g();
                px[2] = c.b();
            }
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([w, h], slice))
}

/// Minimal pure-Rust decoder for uncompressed 24-bit and 32-bit BMP images.
fn decode_bmp(bytes: &[u8], admit: impl FnOnce(usize, usize, usize) -> bool) -> Option<ColorImage> {
    if bytes.len() < 54 {
        return None;
    }
    let pixel_off = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    let w_i = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let h_i = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
    let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);
    if compression != 0 || !matches!(bpp, 24 | 32) || w_i <= 0 || h_i == 0 {
        return None;
    }
    let w = w_i as usize;
    let top_down = h_i < 0;
    let h = h_i.unsigned_abs() as usize;
    let output_bytes = rgba_bytes(w, h)?;
    let bytes_per_px = usize::from(bpp / 8);
    let row_stride = (w * bytes_per_px).div_ceil(4) * 4;
    let needed = pixel_off.checked_add(row_stride.checked_mul(h)?)?;
    if needed > bytes.len() || !admit(w, h, output_bytes) {
        return None;
    }
    let mut pixels = Vec::with_capacity(output_bytes / 4);
    for row in 0..h {
        let src_row = if top_down { row } else { h - 1 - row };
        let src = &bytes[pixel_off + src_row * row_stride..pixel_off + (src_row + 1) * row_stride];
        for x in 0..w {
            let si = x * bytes_per_px;
            let alpha = if bytes_per_px == 4 && src[si + 3] != 0 { src[si + 3] } else { 255 };
            pixels.push(Color32::from_rgba_unmultiplied(src[si + 2], src[si + 1], src[si], alpha));
        }
    }
    Some(ColorImage::new([w, h], pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_rejects_rgba_expansion_and_overflow() {
        assert_eq!(rgba_bytes(4096, 2048), Some(MAX_DECODE_BYTES));
        assert_eq!(rgba_bytes(4096, 2049), None);
        assert_eq!(rgba_bytes(0, 2), None);
        assert_eq!(rgba_bytes(usize::MAX, 2), None);
        assert!(decode(Kind::Raw(2, 2), &[0; 15], |_, _, _| true).is_none());
    }

    #[test]
    fn oversized_jpeg_dimensions_downsample_cleanly_and_reject_bombs() {
        assert_eq!(target_jpeg_size(1200, 1600), Some((1200, 1600)));
        let (ow, oh) = target_jpeg_size(4960, 7014).expect("600dpi A4 scan must be accepted via downsample");
        assert!(ow <= DOWNSAMPLE_MAX_SIDE && oh <= DOWNSAMPLE_MAX_SIDE);
        assert!(ow * oh * 4 <= DOWNSAMPLE_MAX_RGBA);
        assert!(ow >= 1400 && oh >= 2000, "unexpected downsampled dims {ow}x{oh}");
        let (ow2, oh2) = target_jpeg_size(5100, 7020).expect("5100x7020 scan accepted");
        assert!(ow2 <= DOWNSAMPLE_MAX_SIDE && oh2 <= DOWNSAMPLE_MAX_SIDE);
        assert!(target_jpeg_size(16_385, 100).is_none(), "exceeds MAX_JPEG_SIDE");
        assert!(target_jpeg_size(10_000, 10_000).is_none(), "exceeds MAX_JPEG_PIXELS bomb cap");
    }

    #[test]
    fn box_downsample_averages_and_applies_inversion_and_separation() {
        // 2x2 grayscale block [0, 100, 100, 200] -> avg 100
        let img = box_downsample(&[0, 100, 100, 200], 2, 2, 1, 1, 1, PixelTransform::Invert);
        assert_eq!(img.size, [1, 1]);
        assert_eq!(img.pixels[0], Color32::from_rgb(155, 155, 155));

        let sep = box_downsample(&[255, 255, 255, 255], 2, 2, 1, 1, 1, PixelTransform::Separation([10, 20, 200]));
        assert_eq!(sep.pixels[0], Color32::from_rgb(10, 20, 200));
        let white = box_downsample(&[0, 0, 0, 0], 2, 2, 1, 1, 1, PixelTransform::Separation([10, 20, 200]));
        assert_eq!(white.pixels[0], Color32::WHITE);
    }

    #[test]
    fn target_jpeg_size_downsamples_smoothly_above_16_mib_without_cliff() {
        assert_eq!(target_jpeg_size(2560, 1440), Some((2560, 1440)));
        let (ow, oh) = target_jpeg_size(2500, 3000).expect("30 MiB JPEG must downsample smoothly");
        assert!(ow * oh * 4 <= DOWNSAMPLE_MAX_RGBA, "got {ow}x{oh}");
        assert!(ow <= DOWNSAMPLE_MAX_SIDE && oh <= DOWNSAMPLE_MAX_SIDE);
    }

    #[test]
    fn cmyk_and_ycck_jpegs_decode_accurate_opaque_colors_without_stride_corruption() {
        // Real 16x16 4-channel CMYK JPEG (Adobe APP14 transform=0, 4 solid 8x8 quadrants):
        // TL=(0,0,0,0) white, TR=(0,255,255,0) red, BL=(255,255,0,0) blue, BR=(0,0,0,255) black.
        const CMYK_16X16: &[u8] = &[
            255, 216, 255, 238, 0, 14, 65, 100, 111, 98, 101, 0, 100, 0, 0, 0, 0, 0, 255, 219, 0, 67, 0, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 255, 192, 0, 20, 8, 0, 16, 0, 16, 4,
            67, 17, 0, 77, 17, 0, 89, 17, 0, 75, 17, 0, 255, 196, 0, 31, 0, 0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0,
            0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 255, 196, 0, 181, 16, 0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0,
            1, 125, 1, 2, 3, 0, 4, 17, 5, 18, 33, 49, 65, 6, 19, 81, 97, 7, 34, 113, 20, 50, 129, 145, 161, 8, 35, 66,
            177, 193, 21, 82, 209, 240, 36, 51, 98, 114, 130, 9, 10, 22, 23, 24, 25, 26, 37, 38, 39, 40, 41, 42, 52,
            53, 54, 55, 56, 57, 58, 67, 68, 69, 70, 71, 72, 73, 74, 83, 84, 85, 86, 87, 88, 89, 90, 99, 100, 101, 102,
            103, 104, 105, 106, 115, 116, 117, 118, 119, 120, 121, 122, 131, 132, 133, 134, 135, 136, 137, 138, 146,
            147, 148, 149, 150, 151, 152, 153, 154, 162, 163, 164, 165, 166, 167, 168, 169, 170, 178, 179, 180, 181,
            182, 183, 184, 185, 186, 194, 195, 196, 197, 198, 199, 200, 201, 202, 210, 211, 212, 213, 214, 215, 216,
            217, 218, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 241, 242, 243, 244, 245, 246, 247, 248, 249,
            250, 255, 218, 0, 14, 4, 67, 0, 77, 0, 89, 0, 75, 0, 0, 63, 0, 255, 0, 63, 250, 255, 0, 63, 250, 255, 0,
            63, 250, 255, 0, 63, 250, 43, 253, 254, 43, 253, 254, 40, 175, 247, 248, 162, 191, 192, 30, 138, 255, 0, 0,
            122, 255, 0, 0, 122, 43, 253, 254, 43, 255, 217,
        ];

        // 1. PDF `/DeviceCMYK` without `/Decode` (standard PDF ink: 0=white, 255=ink).
        let img = decode(Kind::Jpeg(PdfJpegColor::Normal), CMYK_16X16, |_, _, _| true).expect("decode PDF CMYK JPEG");
        assert_eq!(img.size, [16, 16]);
        assert!(img.pixels.iter().all(|p| p.a() == 255), "all CMYK pixels must be opaque (no 3-vs-4 stride bug)");
        let tl = img.pixels[4 * 16 + 4];
        let tr = img.pixels[4 * 16 + 12];
        let bl = img.pixels[12 * 16 + 4];
        let br = img.pixels[12 * 16 + 12];
        assert!(tl.r() > 250 && tl.g() > 250 && tl.b() > 250, "TL must be white, got {tl:?}");
        assert!(tr.r() > 250 && tr.g() < 5 && tr.b() < 5, "TR must be bright red, got {tr:?}");
        assert!(bl.r() < 5 && bl.g() < 5 && bl.b() > 250, "BL must be bright blue, got {bl:?}");
        assert!(br.r() < 5 && br.g() < 5 && br.b() < 5, "BR must be black, got {br:?}");

        // 2. PDF `/DeviceCMYK` with `/Decode [1 0 1 0 1 0 1 0]` (PdfJpegColor::Invert in CMYK space).
        let inv = decode(Kind::Jpeg(PdfJpegColor::Invert), CMYK_16X16, |_, _, _| true).expect("decode inverted CMYK");
        let inv_tl = inv.pixels[4 * 16 + 4]; // (0,0,0,0) inverted -> (255,255,255,255) -> black
        let inv_br = inv.pixels[12 * 16 + 12]; // (0,0,0,255) inverted -> (255,255,255,0) -> (0,0,0) black
        assert!(inv_tl.r() < 5 && inv_tl.g() < 5 && inv_tl.b() < 5, "inverted white CMYK is black: {inv_tl:?}");
        assert!(inv_br.r() < 5 && inv_br.g() < 5 && inv_br.b() < 5, "inverted K=255 CMYK is black: {inv_br:?}");

        // 3. YCCK -> CMYK helper verifies both standard PDF white and Adobe-inverted red.
        assert_eq!(ycck_to_cmyk(255, 128, 128, 0), [0, 0, 0, 0]);
        assert_eq!(ycck_to_cmyk(0, 128, 128, 255), [255, 255, 255, 255]);
        let ds_cmyk = box_downsample(&[0, 255, 255, 0, 0, 255, 255, 0], 2, 1, 4, 1, 1, PixelTransform::Identity);
        assert_eq!(ds_cmyk.pixels[0], Color32::from_rgb(255, 0, 0));
    }
}
