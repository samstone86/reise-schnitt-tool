//! Pure-Rust video frame quality analysis and `ffmpeg` grayscale streaming.
//!
//! Decodes media at a low analysis frame rate ([`ANALYSIS_FPS`]) into 8-bit
//! grayscale frames via an `ffmpeg` `rawvideo` pipe and computes per-window
//! sharpness, exposure, black/freeze detection, global motion, camera shake,
//! and hard scene cuts. Frames are processed incrementally so memory usage
//! stays bounded regardless of clip duration.

use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{CutError, Result};
use crate::models::{MediaMetadata, Orientation};

/// Default analysis window duration in seconds.
pub const DEFAULT_WINDOW_SECS: f64 = 0.5;

/// Target frame rate used when streaming video frames from `ffmpeg`.
pub const ANALYSIS_FPS: f64 = 4.0;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Maximum stderr bytes captured from `ffmpeg` for error diagnostics.
const MAX_STDERR_BYTES: u64 = 64 * 1024;

/// Luminance threshold at or below which a pixel is considered clipped black.
const CLIPPED_BLACK_THRESHOLD: u8 = 12;

/// Luminance threshold at or above which a pixel is considered clipped white.
const CLIPPED_WHITE_THRESHOLD: u8 = 243;

/// Mean luma upper bound for classifying a window as a black frame.
const BLACK_FRAME_MAX_LUMA: f32 = 0.05;

/// Clipped-black ratio lower bound for classifying a window as a black frame.
const BLACK_FRAME_MIN_CLIPPED_RATIO: f32 = 0.90;

/// Mean absolute pixel difference (0..=255 scale) below which a window is frozen.
const FREEZE_MAD_THRESHOLD: f64 = 0.8;

/// Half-saturation constant for mapping Laplacian variance to `0.0..=1.0` sharpness.
const LAPLACIAN_SHARPNESS_K: f64 = 800.0;

/// Maximum 1D search radius in pixels for global translation estimation.
const MAX_MOTION_SEARCH_RADIUS: usize = 16;

/// Minimum normalized cross-correlation required to accept a non-zero shift.
const MIN_PROJECTION_CORRELATION: f32 = 0.2;

/// Half-saturation constant (pixels/frame^2) for mapping acceleration to `shake_score`.
const SHAKE_ACCEL_K: f32 = 4.0;

/// Half-saturation constant (pixels/frame) for global shift contribution to `motion_amount`.
const MOTION_SHIFT_K: f32 = 6.0;

/// Half-saturation constant (0..=255 MAD) for pixel-change contribution to `motion_amount`.
const MOTION_MAD_K: f32 = 20.0;

/// Number of bins in the luminance histogram used for scene-cut detection.
const HISTOGRAM_BINS: usize = 32;

/// L1 histogram distance threshold (`0.0..=2.0` range) for flagging a scene cut.
const SCENE_CHANGE_L1_THRESHOLD: f32 = 0.55;

/// Visual quality metrics aggregated over a single analysis time window.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoWindowMetrics {
    /// Window start time in seconds relative to clip start.
    pub start_secs: f64,
    /// Window end time in seconds relative to clip start.
    pub end_secs: f64,
    /// Normalized sharpness metric (`0.0..=1.0`, higher is sharper).
    pub sharpness: f32,
    /// Mean luminance (`0.0..=1.0`).
    pub mean_luma: f32,
    /// Fraction of pixels clipped to black (`0.0..=1.0`).
    pub clipped_black_ratio: f32,
    /// Fraction of pixels clipped to white (`0.0..=1.0`).
    pub clipped_white_ratio: f32,
    /// Camera shake severity (`0.0..=1.0`, higher means shakier).
    pub shake_score: f32,
    /// Overall visual motion magnitude (`0.0..=1.0`, stored in V1 for V2 pacing).
    pub motion_amount: f32,
    /// Whether the window is predominantly black.
    pub is_black: bool,
    /// Whether the window consists of frozen / static frames.
    pub is_freeze: bool,
    /// Whether a hard scene cut occurred within this window.
    pub scene_change: bool,
}

/// Returns the aspect-matched target `(width, height)` for grayscale analysis
/// without black padding, based on the clip's display [`Orientation`].
pub fn target_analysis_dimensions(orientation: Orientation) -> (usize, usize) {
    match orientation {
        Orientation::Landscape => (320, 180),
        Orientation::Portrait => (180, 320),
        Orientation::Square => (240, 240),
    }
}

/// Analyzes a sequence of 8-bit grayscale frames into per-window [`VideoWindowMetrics`].
///
/// Each element of `frames` must contain `width * height` bytes in row-major order.
/// Returns an empty vector if inputs are invalid or no complete frames are provided.
pub fn analyze_grayscale_frames(
    frames: &[&[u8]],
    width: usize,
    height: usize,
    fps: f64,
    window_secs: f64,
) -> Vec<VideoWindowMetrics> {
    if frames.is_empty()
        || width == 0
        || height == 0
        || !fps.is_finite()
        || fps <= 0.0
        || !window_secs.is_finite()
        || window_secs <= 0.0
    {
        return Vec::new();
    }

    let expected_len = match width.checked_mul(height) {
        Some(len) => len,
        None => return Vec::new(),
    };

    let mut analyzer = VideoStreamAnalyzer::new(width, height, fps, window_secs);
    for frame in frames {
        if frame.len() < expected_len {
            continue;
        }
        analyzer.push_frame(&frame[..expected_len]);
    }
    analyzer.finish()
}

/// Streams grayscale video frames from `source_path` via `ffmpeg` and computes
/// per-window [`VideoWindowMetrics`].
///
/// - Scales frames to exact orientation-matched dimensions without black padding.
/// - Processes one frame at a time so memory stays small even for long recordings.
/// - Checks `cancel` before spawning and between frames; on cancellation, terminates
///   the `ffmpeg` subprocess and returns [`CutError::Cancelled`].
pub fn analyze_video_file(
    ffmpeg_bin: &Path,
    source_path: &Path,
    metadata: &MediaMetadata,
    window_secs: f64,
    cancel: &AtomicBool,
) -> Result<Vec<VideoWindowMetrics>> {
    if !window_secs.is_finite() || window_secs <= 0.0 {
        return Err(CutError::InvalidInput(format!(
            "analysis window_secs must be positive and finite, got {window_secs}"
        )));
    }

    if cancel.load(Ordering::SeqCst) {
        return Err(CutError::Cancelled);
    }

    let (width, height) = target_analysis_dimensions(metadata.orientation);
    let frame_bytes = width.checked_mul(height).ok_or_else(|| {
        CutError::InvalidInput("video analysis frame dimensions overflowed".to_string())
    })?;

    let vf_arg = format!("fps={ANALYSIS_FPS},scale={width}:{height},format=gray");
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(source_path)
        .args([
            "-an", "-sn", "-dn", "-vf", &vf_arg, "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|err| CutError::io(source_path, err))?;

    let stdout = match child.stdout.take() {
        Some(out) => out,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CutError::io(
                source_path,
                std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "failed to capture ffmpeg stdout pipe",
                ),
            ));
        }
    };

    // Drain stderr on a helper thread so ffmpeg can never block on a full stderr pipe.
    let stderr_handle = child.stderr.take().map(|stderr| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut limited = stderr.take(MAX_STDERR_BYTES);
            let _ = limited.read_to_end(&mut buf);
            buf
        })
    });

    let mut reader = BufReader::with_capacity(frame_bytes.saturating_mul(2).max(8192), stdout);
    let mut frame_buf = vec![0u8; frame_bytes];
    let mut analyzer = VideoStreamAnalyzer::new(width, height, ANALYSIS_FPS, window_secs);

    loop {
        if cancel.load(Ordering::SeqCst) {
            drop(reader);
            let _ = child.kill();
            let _ = child.wait();
            if let Some(handle) = stderr_handle {
                let _ = handle.join();
            }
            return Err(CutError::Cancelled);
        }

        match read_exact_or_eof(&mut reader, &mut frame_buf) {
            Ok(0) => break,
            Ok(bytes_read) if bytes_read < frame_bytes => {
                tracing::debug!(
                    path = %source_path.display(),
                    bytes_read,
                    expected = frame_bytes,
                    "ignoring incomplete trailing grayscale frame from ffmpeg"
                );
                break;
            }
            Ok(_) => {
                analyzer.push_frame(&frame_buf);
            }
            Err(err) => {
                drop(reader);
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(CutError::io(source_path, err));
            }
        }
    }

    drop(reader);

    if cancel.load(Ordering::SeqCst) {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(handle) = stderr_handle {
            let _ = handle.join();
        }
        return Err(CutError::Cancelled);
    }

    let status = child.wait().map_err(|err| CutError::io(source_path, err))?;
    let stderr_bytes = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();

    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
        let message = if stderr_text.is_empty() {
            format!("ffmpeg video analysis exited with status {status}")
        } else {
            format!("ffmpeg video analysis exited with status {status}: {stderr_text}")
        };
        return Err(CutError::io(source_path, std::io::Error::other(message)));
    }

    Ok(analyzer.finish())
}

/// Reads bytes until `buf` is completely filled or EOF is reached.
fn read_exact_or_eof(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

/// Stateful incremental analyzer that folds grayscale frames into fixed-size windows.
struct VideoStreamAnalyzer {
    width: usize,
    height: usize,
    fps: f64,
    frames_per_window: usize,
    window_start_frame: usize,
    prev_frame: Option<Vec<u8>>,
    prev_row_proj: Option<Vec<f32>>,
    prev_col_proj: Option<Vec<f32>>,
    prev_hist: Option<[f32; HISTOGRAM_BINS]>,
    prev_velocity: Option<(f32, f32)>,
    acc: WindowAccumulator,
    completed: Vec<VideoWindowMetrics>,
}

/// Running sums for the currently active analysis window.
#[derive(Default)]
struct WindowAccumulator {
    frames: usize,
    sum_sharpness: f64,
    sum_mean_luma: f64,
    sum_clipped_black: f64,
    sum_clipped_white: f64,
    sum_mad: f64,
    mad_samples: usize,
    sum_motion: f64,
    motion_samples: usize,
    sum_shake: f64,
    shake_samples: usize,
    scene_change: bool,
}

impl VideoStreamAnalyzer {
    fn new(width: usize, height: usize, fps: f64, window_secs: f64) -> Self {
        let frames_per_window = (fps * window_secs).round().max(1.0) as usize;
        Self {
            width,
            height,
            fps,
            frames_per_window,
            window_start_frame: 0,
            prev_frame: None,
            prev_row_proj: None,
            prev_col_proj: None,
            prev_hist: None,
            prev_velocity: None,
            acc: WindowAccumulator::default(),
            completed: Vec::new(),
        }
    }

    fn push_frame(&mut self, frame: &[u8]) {
        let sharpness = compute_sharpness(frame, self.width, self.height);
        let (mean_luma, clipped_black_ratio, clipped_white_ratio, hist) =
            compute_exposure_and_histogram(frame);
        let (row_proj, col_proj) = compute_projections(frame, self.width, self.height);

        self.acc.frames += 1;
        self.acc.sum_sharpness += f64::from(sharpness);
        self.acc.sum_mean_luma += f64::from(mean_luma);
        self.acc.sum_clipped_black += f64::from(clipped_black_ratio);
        self.acc.sum_clipped_white += f64::from(clipped_white_ratio);

        if let (Some(prev_frame), Some(prev_row), Some(prev_col), Some(prev_hist)) = (
            self.prev_frame.as_deref(),
            self.prev_row_proj.as_deref(),
            self.prev_col_proj.as_deref(),
            self.prev_hist.as_ref(),
        ) {
            let mad = compute_frame_mad(prev_frame, frame);
            self.acc.sum_mad += mad;
            self.acc.mad_samples += 1;

            let hist_l1 = histogram_l1_distance(prev_hist, &hist);
            let is_cut = hist_l1 > SCENE_CHANGE_L1_THRESHOLD;
            if is_cut {
                self.acc.scene_change = true;
                // Do not treat an unrelated scene cut as camera acceleration.
                self.prev_velocity = None;
            } else {
                let dx = estimate_shift_1d(prev_col, &col_proj, MAX_MOTION_SEARCH_RADIUS);
                let dy = estimate_shift_1d(prev_row, &row_proj, MAX_MOTION_SEARCH_RADIUS);

                let shift_mag = dx.hypot(dy);
                let shift_norm = shift_mag / (shift_mag + MOTION_SHIFT_K);
                let mad_f32 = mad as f32;
                let mad_norm = mad_f32 / (mad_f32 + MOTION_MAD_K);
                let motion = (0.5 * shift_norm + 0.5 * mad_norm).clamp(0.0, 1.0);
                self.acc.sum_motion += f64::from(motion);
                self.acc.motion_samples += 1;

                if let Some((prev_dx, prev_dy)) = self.prev_velocity {
                    let accel = (dx - prev_dx).hypot(dy - prev_dy);
                    let shake = (accel / (accel + SHAKE_ACCEL_K)).clamp(0.0, 1.0);
                    self.acc.sum_shake += f64::from(shake);
                    self.acc.shake_samples += 1;
                }
                self.prev_velocity = Some((dx, dy));
            }
        }

        match &mut self.prev_frame {
            Some(buf) => {
                buf.clear();
                buf.extend_from_slice(frame);
            }
            None => {
                self.prev_frame = Some(frame.to_vec());
            }
        }
        self.prev_row_proj = Some(row_proj);
        self.prev_col_proj = Some(col_proj);
        self.prev_hist = Some(hist);

        if self.acc.frames >= self.frames_per_window {
            self.flush_window();
        }
    }

    fn flush_window(&mut self) {
        if self.acc.frames == 0 {
            return;
        }

        let count = self.acc.frames as f64;
        let start_secs = self.window_start_frame as f64 / self.fps;
        let end_secs = (self.window_start_frame + self.acc.frames) as f64 / self.fps;

        let sharpness = clamp_unit((self.acc.sum_sharpness / count) as f32);
        let mean_luma = clamp_unit((self.acc.sum_mean_luma / count) as f32);
        let clipped_black_ratio = clamp_unit((self.acc.sum_clipped_black / count) as f32);
        let clipped_white_ratio = clamp_unit((self.acc.sum_clipped_white / count) as f32);

        let motion_amount = if self.acc.motion_samples > 0 {
            clamp_unit((self.acc.sum_motion / self.acc.motion_samples as f64) as f32)
        } else {
            0.0
        };
        let shake_score = if self.acc.shake_samples > 0 {
            clamp_unit((self.acc.sum_shake / self.acc.shake_samples as f64) as f32)
        } else {
            0.0
        };

        let is_black =
            mean_luma < BLACK_FRAME_MAX_LUMA && clipped_black_ratio > BLACK_FRAME_MIN_CLIPPED_RATIO;
        let is_freeze = if self.acc.mad_samples > 0 {
            (self.acc.sum_mad / self.acc.mad_samples as f64) < FREEZE_MAD_THRESHOLD
        } else {
            false
        };

        self.completed.push(VideoWindowMetrics {
            start_secs,
            end_secs,
            sharpness,
            mean_luma,
            clipped_black_ratio,
            clipped_white_ratio,
            shake_score,
            motion_amount,
            is_black,
            is_freeze,
            scene_change: self.acc.scene_change,
        });

        self.window_start_frame += self.acc.frames;
        self.acc = WindowAccumulator::default();
    }

    fn finish(mut self) -> Vec<VideoWindowMetrics> {
        self.flush_window();
        self.completed
    }
}

/// Clamps a floating-point metric into `0.0..=1.0`, mapping non-finite values to `0.0`.
#[inline]
fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Computes normalized sharpness (`0.0..=1.0`) using 3x3 Laplacian variance on interior pixels.
fn compute_sharpness(frame: &[u8], width: usize, height: usize) -> f32 {
    if width < 3 || height < 3 {
        return 0.0;
    }

    let interior_count = (width - 2) * (height - 2);
    if interior_count == 0 {
        return 0.0;
    }

    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;

    for y in 1..(height - 1) {
        let row = y * width;
        let up = row - width;
        let down = row + width;
        for x in 1..(width - 1) {
            let center = i32::from(frame[row + x]);
            let lap = i32::from(frame[up + x])
                + i32::from(frame[down + x])
                + i32::from(frame[row + x - 1])
                + i32::from(frame[row + x + 1])
                - 4 * center;
            let lap_f = f64::from(lap);
            sum += lap_f;
            sum_sq += lap_f * lap_f;
        }
    }

    let n = interior_count as f64;
    let mean = sum / n;
    let variance = (sum_sq / n - mean * mean).max(0.0);
    let normalized = variance / (variance + LAPLACIAN_SHARPNESS_K);
    clamp_unit(normalized as f32)
}

/// Computes `(mean_luma, clipped_black_ratio, clipped_white_ratio, normalized_histogram)`.
fn compute_exposure_and_histogram(frame: &[u8]) -> (f32, f32, f32, [f32; HISTOGRAM_BINS]) {
    let mut hist_counts = [0u32; HISTOGRAM_BINS];
    if frame.is_empty() {
        return (0.0, 0.0, 0.0, [0.0; HISTOGRAM_BINS]);
    }

    let mut sum_luma = 0u64;
    let mut clipped_black = 0usize;
    let mut clipped_white = 0usize;

    for &pixel in frame {
        sum_luma += u64::from(pixel);
        if pixel <= CLIPPED_BLACK_THRESHOLD {
            clipped_black += 1;
        }
        if pixel >= CLIPPED_WHITE_THRESHOLD {
            clipped_white += 1;
        }
        let bin = usize::from(pixel >> 3);
        hist_counts[bin] += 1;
    }

    let total = frame.len() as f64;
    let mean_luma = clamp_unit((sum_luma as f64 / (total * 255.0)) as f32);
    let clipped_black_ratio = clamp_unit((clipped_black as f64 / total) as f32);
    let clipped_white_ratio = clamp_unit((clipped_white as f64 / total) as f32);

    let inv_total = 1.0_f32 / frame.len() as f32;
    let mut hist = [0.0_f32; HISTOGRAM_BINS];
    for (dst, &count) in hist.iter_mut().zip(hist_counts.iter()) {
        *dst = count as f32 * inv_total;
    }

    (mean_luma, clipped_black_ratio, clipped_white_ratio, hist)
}

/// Computes mean absolute pixel difference (`0.0..=255.0`) between two equal-sized frames.
fn compute_frame_mad(prev: &[u8], curr: &[u8]) -> f64 {
    let len = prev.len().min(curr.len());
    if len == 0 {
        return 0.0;
    }

    let mut sum_diff = 0u64;
    for (&a, &b) in prev[..len].iter().zip(curr[..len].iter()) {
        sum_diff += u64::from(a.abs_diff(b));
    }
    sum_diff as f64 / len as f64
}

/// Computes the L1 distance (`0.0..=2.0`) between two normalized 32-bin histograms.
fn histogram_l1_distance(a: &[f32; HISTOGRAM_BINS], b: &[f32; HISTOGRAM_BINS]) -> f32 {
    let mut dist = 0.0_f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dist += (x - y).abs();
    }
    dist
}

/// Computes 1D mean row and column luminance projections for fast global motion estimation.
fn compute_projections(frame: &[u8], width: usize, height: usize) -> (Vec<f32>, Vec<f32>) {
    let mut row_proj = vec![0.0_f32; height];
    let mut col_proj = vec![0.0_f32; width];

    if width == 0 || height == 0 {
        return (row_proj, col_proj);
    }

    let inv_w = 1.0_f32 / width as f32;
    let inv_h = 1.0_f32 / height as f32;

    for y in 0..height {
        let row_slice = &frame[y * width..(y + 1) * width];
        let mut row_sum = 0u32;
        for (x, &pixel) in row_slice.iter().enumerate() {
            let p = u32::from(pixel);
            row_sum += p;
            col_proj[x] += p as f32;
        }
        row_proj[y] = row_sum as f32 * inv_w;
    }

    for col in &mut col_proj {
        *col *= inv_h;
    }

    (row_proj, col_proj)
}

/// Estimates 1D translation `d` in `[-max_radius, max_radius]` such that
/// `curr[i + d] ≈ prev[i]` using zero-mean normalized cross-correlation with
/// parabolic sub-pixel refinement.
fn estimate_shift_1d(prev: &[f32], curr: &[f32], max_radius: usize) -> f32 {
    let len = prev.len().min(curr.len());
    if len < 4 {
        return 0.0;
    }

    let radius = max_radius.min(len / 4);
    if radius == 0 {
        return 0.0;
    }

    let span = 2 * radius + 1;
    let mut scores = vec![f32::NEG_INFINITY; span];
    let mut best_idx = radius; // corresponds to shift = 0
    let mut best_score = f32::NEG_INFINITY;

    for (idx, score_slot) in scores.iter_mut().enumerate() {
        let shift = idx as isize - radius as isize;
        let corr = zncc_at_shift(prev, curr, len, shift);
        *score_slot = corr;

        // Prefer smaller |shift| on exact ties by requiring strict improvement
        // or equal score with smaller magnitude.
        let is_better = corr > best_score
            || (corr == best_score
                && shift.unsigned_abs() < (best_idx as isize - radius as isize).unsigned_abs());
        if is_better {
            best_score = corr;
            best_idx = idx;
        }
    }

    if !best_score.is_finite() || best_score < MIN_PROJECTION_CORRELATION {
        return 0.0;
    }

    let best_shift = best_idx as isize - radius as isize;

    // Parabolic sub-pixel refinement when the peak is strictly interior.
    if best_idx > 0 && best_idx + 1 < span {
        let c_left = scores[best_idx - 1];
        let c_center = scores[best_idx];
        let c_right = scores[best_idx + 1];
        if c_left.is_finite() && c_center.is_finite() && c_right.is_finite() {
            let denom = c_left - 2.0 * c_center + c_right;
            if denom < -1e-6 {
                let delta = (0.5 * (c_left - c_right) / denom).clamp(-0.5, 0.5);
                return best_shift as f32 + delta;
            }
        }
    }

    best_shift as f32
}

/// Computes zero-mean normalized cross-correlation between `prev` and `curr`
/// shifted by `shift` (`curr[i + shift]` aligned with `prev[i]`).
fn zncc_at_shift(prev: &[f32], curr: &[f32], len: usize, shift: isize) -> f32 {
    let (a, b) = if shift >= 0 {
        let s = shift as usize;
        (&prev[..len - s], &curr[s..len])
    } else {
        let s = (-shift) as usize;
        (&prev[s..len], &curr[..len - s])
    };

    let n = a.len();
    if n < 2 {
        return f32::NEG_INFINITY;
    }

    let n_f = n as f64;
    let mean_a = a.iter().map(|&v| f64::from(v)).sum::<f64>() / n_f;
    let mean_b = b.iter().map(|&v| f64::from(v)).sum::<f64>() / n_f;

    let mut num = 0.0_f64;
    let mut var_a = 0.0_f64;
    let mut var_b = 0.0_f64;

    for (&va, &vb) in a.iter().zip(b.iter()) {
        let da = f64::from(va) - mean_a;
        let db = f64::from(vb) - mean_b;
        num += da * db;
        var_a += da * da;
        var_b += db * db;
    }

    let denom = (var_a * var_b).sqrt();
    if denom < 1e-3 {
        return f32::NEG_INFINITY;
    }

    (num / denom) as f32
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::models::{MediaMetadata, Orientation};

    /// Builds a uniform grayscale frame filled with `value`.
    fn solid_frame(width: usize, height: usize, value: u8) -> Vec<u8> {
        vec![value; width * height]
    }

    /// Builds a crisp checkerboard pattern with tile size `tile`.
    fn checkerboard_frame(width: usize, height: usize, tile: usize, low: u8, high: u8) -> Vec<u8> {
        let mut buf = vec![0u8; width * height];
        for y in 0..height {
            for x in 0..width {
                let is_high = ((x / tile) + (y / tile)).is_multiple_of(2);
                buf[y * width + x] = if is_high { high } else { low };
            }
        }
        buf
    }

    /// Builds a smooth low-frequency gradient frame (visually blurry / low edge energy).
    fn smooth_gradient_frame(width: usize, height: usize) -> Vec<u8> {
        let mut buf = vec![0u8; width * height];
        for y in 0..height {
            for x in 0..width {
                let fx = x as f64 / width.max(1) as f64;
                let fy = y as f64 / height.max(1) as f64;
                let val = 100.0 + 50.0 * fx + 30.0 * fy;
                buf[y * width + x] = val.round().clamp(0.0, 255.0) as u8;
            }
        }
        buf
    }

    /// Builds a non-periodic textured virtual canvas and crops a `(width x height)` viewport
    /// at `(offset_x, offset_y)`. Non-periodic rectangles ensure unique 1D projection peaks.
    fn textured_viewport(width: usize, height: usize, offset_x: usize, offset_y: usize) -> Vec<u8> {
        let mut buf = vec![96u8; width * height];
        let rects: &[(usize, usize, usize, usize, u8)] = &[
            (18, 14, 10, 34, 220),
            (37, 26, 22, 12, 35),
            (64, 18, 14, 42, 235),
            (86, 36, 18, 20, 28),
            (112, 22, 12, 38, 210),
            (46, 52, 28, 10, 200),
            (94, 62, 24, 14, 40),
        ];

        for y in 0..height {
            let cy = y + offset_y;
            for x in 0..width {
                let cx = x + offset_x;
                let mut val = 96u8;
                for &(rx, ry, rw, rh, luma) in rects {
                    if cx >= rx && cx < rx + rw && cy >= ry && cy < ry + rh {
                        val = luma;
                    }
                }
                buf[y * width + x] = val;
            }
        }
        buf
    }

    #[test]
    fn target_dimensions_match_orientation_without_padding() {
        assert_eq!(
            target_analysis_dimensions(Orientation::Landscape),
            (320, 180)
        );
        assert_eq!(
            target_analysis_dimensions(Orientation::Portrait),
            (180, 320)
        );
        assert_eq!(target_analysis_dimensions(Orientation::Square), (240, 240));
    }

    #[test]
    fn sharpness_distinguishes_crisp_pattern_from_blurry_and_flat() {
        let w = 64;
        let h = 64;
        let sharp = checkerboard_frame(w, h, 4, 20, 235);
        let blurry = smooth_gradient_frame(w, h);
        let flat = solid_frame(w, h, 128);

        let sharp_metrics = analyze_grayscale_frames(&[&sharp, &sharp], w, h, 4.0, 0.5);
        let blurry_metrics = analyze_grayscale_frames(&[&blurry, &blurry], w, h, 4.0, 0.5);
        let flat_metrics = analyze_grayscale_frames(&[&flat, &flat], w, h, 4.0, 0.5);

        assert_eq!(sharp_metrics.len(), 1);
        assert!(
            sharp_metrics[0].sharpness >= 0.6,
            "expected sharp checkerboard >= 0.6, got {}",
            sharp_metrics[0].sharpness
        );
        assert!(
            blurry_metrics[0].sharpness <= 0.2,
            "expected smooth gradient <= 0.2, got {}",
            blurry_metrics[0].sharpness
        );
        assert!(
            flat_metrics[0].sharpness <= 0.01,
            "expected flat frame near 0.0, got {}",
            flat_metrics[0].sharpness
        );
    }

    #[test]
    fn exposure_and_black_frame_detection() {
        let w = 64;
        let h = 64;
        let black = solid_frame(w, h, 4);
        let underexposed = solid_frame(w, h, 24);
        let overexposed = solid_frame(w, h, 250);

        let black_res = analyze_grayscale_frames(&[&black, &black], w, h, 4.0, 0.5);
        assert!(black_res[0].is_black);
        assert!(black_res[0].mean_luma < 0.05);
        assert!(black_res[0].clipped_black_ratio > 0.90);

        let under_res = analyze_grayscale_frames(&[&underexposed, &underexposed], w, h, 4.0, 0.5);
        assert!(!under_res[0].is_black);
        assert!(under_res[0].mean_luma < 0.15);

        let over_res = analyze_grayscale_frames(&[&overexposed, &overexposed], w, h, 4.0, 0.5);
        assert!(!over_res[0].is_black);
        assert!(over_res[0].mean_luma > 0.95);
        assert!(over_res[0].clipped_white_ratio > 0.95);
    }

    #[test]
    fn freeze_frame_detection_vs_moving_frames() {
        let w = 96;
        let h = 64;
        let f0 = textured_viewport(w, h, 20, 12);
        let frozen_refs: Vec<&[u8]> = vec![&f0, &f0, &f0, &f0];
        let frozen = analyze_grayscale_frames(&frozen_refs, w, h, 4.0, 0.5);

        assert_eq!(frozen.len(), 2);
        assert!(frozen.iter().all(|win| win.is_freeze));
        assert!(frozen.iter().all(|win| win.motion_amount < 0.05));

        let moving_frames: Vec<Vec<u8>> = (0..4)
            .map(|t| textured_viewport(w, h, 10 + t * 5, 12))
            .collect();
        let moving_refs: Vec<&[u8]> = moving_frames.iter().map(Vec::as_slice).collect();
        let moving = analyze_grayscale_frames(&moving_refs, w, h, 4.0, 0.5);

        assert_eq!(moving.len(), 2);
        assert!(moving.iter().all(|win| !win.is_freeze));
        assert!(moving.iter().all(|win| win.motion_amount > 0.15));
    }

    #[test]
    fn steady_pan_has_low_shake_while_handheld_oscillation_has_high_shake() {
        let w = 96;
        let h = 64;

        // Smooth steady pan: constant +4 px/frame horizontal camera translation.
        let pan_frames: Vec<Vec<u8>> = (0..8)
            .map(|t| textured_viewport(w, h, 4 + t * 4, 12))
            .collect();
        let pan_refs: Vec<&[u8]> = pan_frames.iter().map(Vec::as_slice).collect();
        let pan_metrics = analyze_grayscale_frames(&pan_refs, w, h, 4.0, 0.5);

        assert_eq!(pan_metrics.len(), 4);
        let pan_avg_shake = pan_metrics[1..].iter().map(|m| m.shake_score).sum::<f32>() / 3.0;
        let pan_avg_motion =
            pan_metrics.iter().map(|m| m.motion_amount).sum::<f32>() / pan_metrics.len() as f32;

        assert!(
            pan_avg_shake < 0.15,
            "expected steady pan to have low shake_score (< 0.15), got {pan_avg_shake}"
        );
        assert!(
            pan_avg_motion > 0.15,
            "expected steady pan to have non-zero motion_amount (> 0.15), got {pan_avg_motion}"
        );

        // Oscillating handheld shake: alternating +6/-6 px in x and -4/+4 px in y.
        let shake_frames: Vec<Vec<u8>> = (0..8)
            .map(|t| {
                let (ox, oy) = if t % 2 == 0 { (26, 8) } else { (14, 16) };
                textured_viewport(w, h, ox, oy)
            })
            .collect();
        let shake_refs: Vec<&[u8]> = shake_frames.iter().map(Vec::as_slice).collect();
        let shake_metrics = analyze_grayscale_frames(&shake_refs, w, h, 4.0, 0.5);

        assert_eq!(shake_metrics.len(), 4);
        let jitter_avg_shake = shake_metrics[1..]
            .iter()
            .map(|m| m.shake_score)
            .sum::<f32>()
            / 3.0;

        assert!(
            jitter_avg_shake > 0.65,
            "expected oscillating shake to have high shake_score (> 0.65), got {jitter_avg_shake}"
        );
        assert!(jitter_avg_shake > pan_avg_shake + 0.45);
    }

    #[test]
    fn hard_scene_cut_sets_scene_change_flag() {
        let w = 64;
        let h = 64;
        let dark_scene = checkerboard_frame(w, h, 8, 15, 45);
        let bright_scene = checkerboard_frame(w, h, 8, 195, 235);

        let refs: Vec<&[u8]> = vec![&dark_scene, &dark_scene, &bright_scene, &bright_scene];
        let metrics = analyze_grayscale_frames(&refs, w, h, 4.0, 0.5);

        assert_eq!(metrics.len(), 2);
        assert!(!metrics[0].scene_change);
        assert!(metrics[1].scene_change);
    }

    #[test]
    fn analyze_video_file_honors_pre_cancelled_flag() {
        let cancel = AtomicBool::new(true);
        let meta = MediaMetadata {
            duration_secs: 5.0,
            fps_num: 25,
            fps_den: 1,
            width: 1920,
            height: 1080,
            rotation: 0,
            orientation: Orientation::Landscape,
            codec: "h264".to_string(),
            bit_depth: Some(8),
            is_hdr: false,
            has_audio: true,
            audio_sample_rate: Some(48_000),
            audio_channels: Some(2),
            creation_time: None,
            camera_model: None,
            gps: None,
            timecode: None,
            timecode_fps_num: None,
            timecode_fps_den: None,
            probe_version: 0,
        };

        let result = analyze_video_file(
            Path::new("ffmpeg"),
            Path::new("nonexistent.mp4"),
            &meta,
            DEFAULT_WINDOW_SECS,
            &cancel,
        );
        assert!(matches!(result, Err(CutError::Cancelled)));
    }
}
