//! Screen capture via `grim` and pixel helpers.

use anyhow::{Context, Result, bail};
use image::{RgbaImage, imageops};
use std::process::{Command, Stdio};

/// A region in physical (captured) pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Capture one output by monitor name. PPM skips a PNG compress/decompress
/// round trip, which is most of the time spent opening the overlay.
pub fn capture_monitor(name: &str) -> Result<RgbaImage> {
    let out = Command::new("grim")
        .args(["-o", name, "-t", "ppm", "-"])
        .stderr(Stdio::piped())
        .output()
        .context("failed to run grim (install grim)")?;
    if !out.status.success() {
        bail!("grim failed for {name}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let img = image::load_from_memory(&out.stdout).context("could not decode grim output")?;
    Ok(img.to_rgba8())
}

/// Exact pixel copy of a region (no resampling), clamped to the image.
pub fn crop_pixels(img: &RgbaImage, r: PixelRect) -> RgbaImage {
    let x = r.x.min(img.width().saturating_sub(1));
    let y = r.y.min(img.height().saturating_sub(1));
    let w = r.w.min(img.width() - x).max(1);
    let h = r.h.min(img.height() - y).max(1);
    imageops::crop_imm(img, x, y, w, h).to_image()
}

pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let enc = image::codecs::png::PngEncoder::new_with_quality(
        &mut buf,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    );
    image::ImageEncoder::write_image(enc, img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8)
        .context("PNG encode failed")?;
    Ok(buf)
}

pub fn decode_file(path: &std::path::Path) -> Result<RgbaImage> {
    let img = image::open(path).with_context(|| format!("could not open {}", path.display()))?;
    Ok(img.to_rgba8())
}

/// Mosaic block size. It has a floor that hides body text even on small images.
fn censor_block(img: &RgbaImage) -> u32 {
    (img.width() / 90).clamp(16, 40)
}

/// Mosaic copy of the image, used by the censor (pixelate) tool.
pub fn pixelated_copy(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let block = censor_block(img);
    let mut out = RgbaImage::new(w, h);
    for by in (0..h).step_by(block as usize) {
        for bx in (0..w).step_by(block as usize) {
            let (bw, bh) = (block.min(w - bx), block.min(h - by));
            let mut sum = [0u64; 4];
            for y in by..by + bh {
                for x in bx..bx + bw {
                    for (s, v) in sum.iter_mut().zip(img.get_pixel(x, y).0) {
                        *s += v as u64;
                    }
                }
            }
            let c = image::Rgba(sum.map(|s| (s / (bw * bh) as u64) as u8));
            for y in by..by + bh {
                for x in bx..bx + bw {
                    out.put_pixel(x, y, c);
                }
            }
        }
    }
    out
}

/// Blurred copy. Detail is destroyed by the mosaic first, so the result cannot
/// be sharpened back into text.
pub fn blurred_copy(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return img.clone();
    }
    let mosaic = pixelated_copy(img);
    let factor = 4;
    let (sw, sh) = ((w / factor).max(1), (h / factor).max(1));
    let small = imageops::resize(&mosaic, sw, sh, imageops::FilterType::Triangle);
    let soft = imageops::fast_blur(&small, censor_block(img) as f32 / factor as f32 * 0.8);
    imageops::resize(&soft, w, h, imageops::FilterType::Triangle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn stripes(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, _| {
            let v = if (x / 4) % 2 == 0 { 250 } else { 5 };
            Rgba([v, v, v, 255])
        })
    }

    #[test]
    fn crop_is_pixel_exact_and_clamped() {
        let img = RgbaImage::from_fn(100, 50, |x, y| Rgba([x as u8, y as u8, 7, 255]));
        let c = crop_pixels(&img, PixelRect { x: 11, y: 3, w: 20, h: 10 });
        assert_eq!(c.dimensions(), (20, 10));
        assert_eq!(c.get_pixel(0, 0).0, [11, 3, 7, 255]);
        assert_eq!(c.get_pixel(19, 9).0, [30, 12, 7, 255]);
        let edge = crop_pixels(&img, PixelRect { x: 90, y: 45, w: 50, h: 50 });
        assert_eq!(edge.dimensions(), (10, 5));
    }

    #[test]
    fn censors_remove_fine_detail_even_on_small_images() {
        let img = stripes(200, 100);
        for out in [pixelated_copy(&img), blurred_copy(&img)] {
            assert_eq!(out.dimensions(), (200, 100));
            for x in 40..160 {
                let v = out.get_pixel(x, 50)[0];
                assert!((95..160).contains(&v), "stripes still visible at {x}: {v}");
            }
        }
        assert_eq!(blurred_copy(&RgbaImage::new(0, 0)).dimensions(), (0, 0));
    }
}
