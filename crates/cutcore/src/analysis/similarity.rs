//! Visual similarity signatures derived from cached JPEG clip thumbnails.
//!
//! Computes a compact [`VisualSignature`] combining an L2-normalized 3x8-bin RGB
//! color histogram with a 64-bit 8x8 horizontal-gradient perceptual difference
//! hash (dHash). Pure Rust using the `image` crate (JPEG-only).

use std::fs;
use std::path::{Path, PathBuf};

use image::imageops::{self, FilterType};
use image::{ImageFormat, Rgb, RgbImage};

use crate::error::{CutError, Result};
use crate::models::VisualSignature;

/// Maximum number of cached thumbnails sampled per clip when aggregating a
/// clip-level [`VisualSignature`].
const MAX_SAMPLED_THUMBNAILS: usize = 5;

/// Computes a [`VisualSignature`] (L2-normalized 3x8 RGB histogram + 64-bit dHash)
/// from an in-memory RGB image.
///
/// Empty images (`width == 0 || height == 0`) return an all-zero signature.
pub fn compute_signature_from_rgb(img: &RgbImage) -> VisualSignature {
    if img.width() == 0 || img.height() == 0 {
        return VisualSignature {
            rgb_histogram: [0.0; 24],
            dhash: 0,
        };
    }

    let mut counts = [0.0f64; 24];
    for Rgb([r, g, b]) in img.pixels() {
        let r_bin = usize::from(r >> 5);
        let g_bin = usize::from(g >> 5);
        let b_bin = usize::from(b >> 5);
        counts[r_bin] += 1.0;
        counts[8 + g_bin] += 1.0;
        counts[16 + b_bin] += 1.0;
    }

    let rgb_histogram = l2_normalize_histogram(&counts);
    let dhash = compute_dhash(img);

    VisualSignature {
        rgb_histogram,
        dhash,
    }
}

/// Decodes a JPEG byte slice and computes its [`VisualSignature`].
pub fn compute_signature_from_jpeg_bytes(bytes: &[u8]) -> Result<VisualSignature> {
    let decoded = image::load_from_memory_with_format(bytes, ImageFormat::Jpeg).map_err(|err| {
        CutError::InvalidInput(format!("Failed to decode JPEG thumbnail: {err}"))
    })?;
    let rgb = decoded.to_rgb8();
    Ok(compute_signature_from_rgb(&rgb))
}

/// Reads a JPEG file from disk and computes its [`VisualSignature`].
pub fn compute_signature_from_jpeg_path(path: &Path) -> Result<VisualSignature> {
    let bytes = fs::read(path).map_err(|err| CutError::io(path, err))?;
    compute_signature_from_jpeg_bytes(&bytes)
}

/// Aggregates a clip-level [`VisualSignature`] from up to 5 existing JPEG thumbnails.
///
/// - Averages the per-thumbnail RGB histograms and L2-normalizes the result.
/// - Computes a deterministic majority-vote dHash bit per bit position (with the
///   middle decoded thumbnail breaking exact ties).
/// - Logs decode failures via `tracing::warn!` and returns `None` if no thumbnail
///   could be decoded.
pub fn compute_clip_visual_signature(thumbnails: &[PathBuf]) -> Option<VisualSignature> {
    let mut signatures = Vec::new();

    for path in thumbnails
        .iter()
        .filter(|path| path.exists())
        .take(MAX_SAMPLED_THUMBNAILS)
    {
        match compute_signature_from_jpeg_path(path) {
            Ok(sig) => signatures.push(sig),
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "Failed to decode thumbnail for visual signature"
                );
            }
        }
    }

    if signatures.is_empty() {
        return None;
    }

    let mut hist_sum = [0.0f64; 24];
    for sig in &signatures {
        for (acc, &val) in hist_sum.iter_mut().zip(sig.rgb_histogram.iter()) {
            if val.is_finite() {
                *acc += f64::from(val);
            }
        }
    }

    let rgb_histogram = l2_normalize_histogram(&hist_sum);
    let mid_dhash = signatures[signatures.len() / 2].dhash;
    let count = signatures.len();
    let mut dhash = 0u64;

    for bit in 0..64u32 {
        let ones = signatures
            .iter()
            .filter(|sig| ((sig.dhash >> bit) & 1) == 1)
            .count();
        let is_one = ones * 2 > count || (ones * 2 == count && ((mid_dhash >> bit) & 1) == 1);
        if is_one {
            dhash |= 1u64 << bit;
        }
    }

    Some(VisualSignature {
        rgb_histogram,
        dhash,
    })
}

/// Computes the cosine similarity (`0.0..=1.0`) between two 24-bin RGB histograms.
pub fn histogram_cosine_similarity(a: &[f32; 24], b: &[f32; 24]) -> f32 {
    let mut dot = 0.0f64;
    let mut norm_a_sq = 0.0f64;
    let mut norm_b_sq = 0.0f64;

    for (&va, &vb) in a.iter().zip(b.iter()) {
        let fa = if va.is_finite() { f64::from(va) } else { 0.0 };
        let fb = if vb.is_finite() { f64::from(vb) } else { 0.0 };
        dot += fa * fb;
        norm_a_sq += fa * fa;
        norm_b_sq += fb * fb;
    }

    let denom = norm_a_sq.sqrt() * norm_b_sq.sqrt();
    if denom <= 0.0 || !denom.is_finite() {
        return 0.0;
    }

    let cos = (dot / denom) as f32;
    if cos.is_finite() {
        cos.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Computes the Hamming distance (`0..=64`) between two 64-bit dHashes.
pub fn dhash_hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Computes blended visual similarity (`0.0..=1.0`) between two [`VisualSignature`]s.
///
/// Combines `0.5 * histogram_cosine_similarity` with `0.5 * (1.0 - hamming / 64.0)`.
pub fn visual_similarity(a: &VisualSignature, b: &VisualSignature) -> f32 {
    let hist_sim = histogram_cosine_similarity(&a.rgb_histogram, &b.rgb_histogram);
    let hamming = dhash_hamming_distance(a.dhash, b.dhash) as f32;
    let hash_sim = (1.0 - hamming / 64.0).clamp(0.0, 1.0);
    (0.5 * hist_sim + 0.5 * hash_sim).clamp(0.0, 1.0)
}

fn l2_normalize_histogram(values: &[f64; 24]) -> [f32; 24] {
    let norm_sq: f64 = values.iter().map(|&v| v * v).sum();
    let norm = norm_sq.sqrt();
    if norm <= 0.0 || !norm.is_finite() {
        return [0.0; 24];
    }

    let mut out = [0.0f32; 24];
    for (slot, &val) in out.iter_mut().zip(values.iter()) {
        *slot = (val / norm) as f32;
    }
    out
}

fn compute_dhash(img: &RgbImage) -> u64 {
    let resized = imageops::resize(img, 9, 8, FilterType::Triangle);
    let gray = imageops::grayscale(&resized);
    let mut hash = 0u64;

    for y in 0..8u32 {
        for x in 0..8u32 {
            let left = gray.get_pixel(x, y)[0];
            let right = gray.get_pixel(x + 1, y)[0];
            if left > right {
                let bit = y * 8 + x;
                hash |= 1u64 << bit;
            }
        }
    }

    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SIM_SEQ: AtomicU64 = AtomicU64::new(0);

    fn encode_jpeg(img: &RgbImage) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut buf, 95);
        encoder.encode_image(img).expect("encode jpeg");
        buf
    }

    fn make_gradient_image(width: u32, height: u32, inverted: bool) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            let t = if width > 1 {
                (x * 255 / (width - 1)) as u8
            } else {
                0
            };
            let v = if inverted { 255 - t } else { t };
            let accent = if height > 1 {
                (y * 120 / (height - 1)) as u8
            } else {
                0
            };
            if inverted {
                Rgb([0, accent, v])
            } else {
                Rgb([v, accent, 0])
            }
        })
    }

    #[test]
    fn identical_images_have_unit_similarity_and_zero_hamming() {
        let img = make_gradient_image(64, 48, false);
        let sig_a = compute_signature_from_rgb(&img);
        let sig_b = compute_signature_from_rgb(&img);

        let hamming = dhash_hamming_distance(sig_a.dhash, sig_b.dhash);
        assert_eq!(hamming, 0);

        let hist_sim = histogram_cosine_similarity(&sig_a.rgb_histogram, &sig_b.rgb_histogram);
        assert!((hist_sim - 1.0).abs() < 1e-5);

        let sim = visual_similarity(&sig_a, &sig_b);
        assert!((sim - 1.0).abs() < 1e-5);
    }

    #[test]
    fn inverted_and_orthogonal_images_have_low_similarity() {
        let img_a = make_gradient_image(64, 48, false);
        let img_b = make_gradient_image(64, 48, true);

        let sig_a = compute_signature_from_rgb(&img_a);
        let sig_b = compute_signature_from_rgb(&img_b);

        let hamming = dhash_hamming_distance(sig_a.dhash, sig_b.dhash);
        assert!(hamming >= 48, "low hamming: {hamming}");

        let sim = visual_similarity(&sig_a, &sig_b);
        assert!(sim < 0.35, "low similarity: {sim}");

        // Pure orthogonal solid colors (red vs blue) should have low histogram cosine.
        let red = RgbImage::from_pixel(32, 32, Rgb([250, 10, 10]));
        let blue = RgbImage::from_pixel(32, 32, Rgb([10, 10, 250]));
        let r_sig = compute_signature_from_rgb(&red);
        let b_sig = compute_signature_from_rgb(&blue);
        let hist_sim = histogram_cosine_similarity(&r_sig.rgb_histogram, &b_sig.rgb_histogram);
        assert!(hist_sim < 0.5, "low histogram cosine: {hist_sim}");
    }

    #[test]
    fn jpeg_encode_decode_roundtrip_preserves_signature() {
        let img = make_gradient_image(96, 54, false);
        let raw_sig = compute_signature_from_rgb(&img);

        let jpeg_bytes = encode_jpeg(&img);
        let decoded = compute_signature_from_jpeg_bytes(&jpeg_bytes);
        let decoded_sig = decoded.expect("decode jpeg bytes");

        let sim = visual_similarity(&raw_sig, &decoded_sig);
        assert!(sim > 0.90, "low roundtrip similarity: {sim}");
    }

    #[test]
    fn empty_or_unreadable_thumbnail_list_returns_none() {
        assert_eq!(compute_clip_visual_signature(&[]), None);

        let missing = [PathBuf::from("/nonexistent/thumb_0.jpg")];
        assert_eq!(compute_clip_visual_signature(&missing), None);
    }

    #[test]
    fn compute_clip_visual_signature_aggregates_valid_jpegs_and_skips_corrupt() {
        let seq = TEST_SIM_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir_name = format!("cutcore_sim_{}_{seq}", std::process::id());
        let dir = std::env::temp_dir().join(dir_name);
        fs::create_dir_all(&dir).expect("create temp dir");

        let img = make_gradient_image(64, 48, false);
        let jpeg_bytes = encode_jpeg(&img);

        let p0 = dir.join("thumb_0.jpg");
        let p1 = dir.join("thumb_1_corrupt.jpg");
        let p2 = dir.join("thumb_2.jpg");
        fs::write(&p0, &jpeg_bytes).expect("write thumb 0");
        fs::write(&p1, b"not a valid jpeg").expect("write corrupt thumb");
        fs::write(&p2, &jpeg_bytes).expect("write thumb 2");

        let paths = [p0, p1, p2];
        let maybe_sig = compute_clip_visual_signature(&paths);
        let sig = maybe_sig.expect("aggregated signature");
        let single_res = compute_signature_from_jpeg_bytes(&jpeg_bytes);
        let expected = single_res.expect("single signature");
        let sim = visual_similarity(&sig, &expected);
        assert!((sim - 1.0).abs() < 1e-5);

        let _ = fs::remove_dir_all(&dir);
    }
}
