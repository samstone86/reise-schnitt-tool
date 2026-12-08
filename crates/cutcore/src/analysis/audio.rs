//! Pure-Rust audio analysis and `ffmpeg` mono PCM pipe streaming.
//!
//! Computes per-window loudness (RMS in dBFS), lightweight spectral voice-band
//! activity via a Goertzel filter bank, and end-of-clip mechanical click
//! detection without requiring external FFT crates.

use std::f64::consts::PI;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use crate::error::{CutError, Result};

/// Target mono sample rate (Hz) used when streaming PCM audio from `ffmpeg`.
pub const ANALYSIS_SAMPLE_RATE: u32 = 16_000;

/// Minimum reported RMS loudness in dBFS (represents digital silence).
const MIN_DBFS: f32 = -96.0;

/// Maximum reported RMS loudness in dBFS (full-scale digital ceiling).
const MAX_DBFS: f32 = 0.0;

/// Minimum window/sub-frame RMS loudness in dBFS required to consider speech activity.
const SPEECH_FLOOR_DBFS: f32 = -42.0;

/// Sub-frame duration in seconds for Goertzel spectral speech analysis (32 ms = 512 samples at 16 kHz).
const SPEECH_SUBFRAME_SECS: f64 = 0.032;

/// Minimum sample count for a partial speech sub-frame to be spectrally evaluated.
const MIN_SPEECH_SUBFRAME_SAMPLES: usize = 64;

/// Minimum ratio of mean voice-band energy to total band energy (`E_speech / E_total`).
const SPEECH_BAND_RATIO_THRESHOLD: f64 = 0.55;

/// Minimum fraction of sub-frames within a window that must exhibit speech-band dominance.
const SPEECH_SUSTAINED_FRACTION_THRESHOLD: f64 = 0.35;

/// Tail duration in seconds at the end of a clip eligible for end-click detection.
const END_CLICK_TAIL_SECS: f64 = 2.0;

/// Sub-frame duration in seconds for transient click detection (20 ms = 320 samples at 16 kHz).
const CLICK_SUBFRAME_SECS: f64 = 0.020;

/// Minimum linear peak amplitude (~ -24 dBFS) for a transient to be flagged as an end click.
const CLICK_PEAK_THRESHOLD: f32 = 0.063;

/// Minimum peak-to-RMS crest factor required to classify a spike as a mechanical click.
const CLICK_CREST_FACTOR: f32 = 4.0;

/// Maximum number of loud 20 ms sub-frames (80 ms total) for a transient click.
const CLICK_MAX_LOUD_SUBFRAMES: usize = 4;

/// Low-frequency wind/rumble Goertzel probe frequencies (< 250 Hz).
const LOW_BAND_HZ: [f64; 3] = [80.0, 150.0, 220.0];

/// Voice-band Goertzel probe frequencies (300–3400 Hz).
const SPEECH_BAND_HZ: [f64; 8] = [350.0, 550.0, 850.0, 1050.0, 1350.0, 1800.0, 2250.0, 2900.0];

/// High-frequency hiss/sibilance Goertzel probe frequencies (> 4000 Hz).
const HIGH_BAND_HZ: [f64; 3] = [4500.0, 6000.0, 7200.0];

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Audio analysis metrics aggregated over a single time window.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioWindowMetrics {
    /// Window start timestamp in seconds from the beginning of the audio stream.
    pub start_secs: f64,
    /// Window end timestamp in seconds from the beginning of the audio stream.
    pub end_secs: f64,
    /// Window RMS loudness in dBFS, clamped to `[-96.0, 0.0]`.
    pub audio_rms_db: Option<f32>,
    /// Whether sustained voice-band speech energy was detected in this window.
    pub speech_activity: bool,
    /// Whether a short, high-crest mechanical click was detected near the end of the clip.
    pub end_click_detected: bool,
}

/// Streams mono 16 kHz `f32le` PCM audio from `source_path` via `ffmpeg` and
/// computes per-window audio metrics.
///
/// Memory usage remains bounded to a single window buffer regardless of clip
/// duration. Cooperative cancellation is checked between windows via `cancel`.
pub fn analyze_audio_file(
    ffmpeg_bin: &Path,
    source_path: &Path,
    duration_secs: f64,
    window_secs: f64,
    cancel: &AtomicBool,
) -> Result<Vec<AudioWindowMetrics>> {
    if cancel.load(Ordering::SeqCst) {
        return Err(CutError::Cancelled);
    }

    if !window_secs.is_finite() || window_secs <= 0.0 {
        return Err(CutError::InvalidInput(
            "window_secs must be finite and greater than zero".to_string(),
        ));
    }

    let sample_rate_arg = ANALYSIS_SAMPLE_RATE.to_string();
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(source_path)
        .args([
            "-vn",
            "-sn",
            "-dn",
            "-ac",
            "1",
            "-ar",
            &sample_rate_arg,
            "-f",
            "f32le",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|err| CutError::io(ffmpeg_bin, err))?;

    let mut stdout = child.stdout.take().ok_or_else(|| {
        CutError::io(
            source_path,
            io::Error::new(io::ErrorKind::BrokenPipe, "failed to capture ffmpeg stdout"),
        )
    })?;

    // Drain stderr concurrently so the child process can never block on a full stderr pipe.
    let stderr_handle = child.stderr.take().map(|mut stderr| {
        thread::spawn(move || {
            let mut buf = String::new();
            let _ = stderr.read_to_string(&mut buf);
            buf
        })
    });

    let window_samples = ((ANALYSIS_SAMPLE_RATE as f64 * window_secs).round() as usize).max(1);
    let chunk_bytes = window_samples.saturating_mul(std::mem::size_of::<f32>());
    let mut byte_buf = vec![0u8; chunk_bytes];
    let mut sample_buf = Vec::with_capacity(window_samples);

    let initial_capacity = if duration_secs.is_finite() && duration_secs > 0.0 {
        ((duration_secs / window_secs).ceil() as usize).min(100_000)
    } else {
        0
    };
    let mut windows = Vec::with_capacity(initial_capacity);
    let mut state = AudioAnalyzerState::new(ANALYSIS_SAMPLE_RATE);
    let mut total_samples: usize = 0;

    loop {
        if cancel.load(Ordering::SeqCst) {
            drop(stdout);
            let _ = child.kill();
            let _ = child.wait();
            if let Some(handle) = stderr_handle {
                let _ = handle.join();
            }
            return Err(CutError::Cancelled);
        }

        let bytes_read = match read_full_or_eof(&mut stdout, &mut byte_buf) {
            Ok(n) => n,
            Err(err) => {
                drop(stdout);
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(CutError::io(source_path, err));
            }
        };

        let complete_samples = bytes_read / std::mem::size_of::<f32>();
        if complete_samples == 0 {
            break;
        }

        sample_buf.clear();
        for raw in byte_buf[..complete_samples * 4].chunks_exact(4) {
            let sample = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            sample_buf.push(if sample.is_finite() { sample } else { 0.0 });
        }

        let start_secs = total_samples as f64 / ANALYSIS_SAMPLE_RATE as f64;
        total_samples += complete_samples;
        let end_secs = total_samples as f64 / ANALYSIS_SAMPLE_RATE as f64;

        windows.push(state.analyze_window(&sample_buf, start_secs, end_secs));

        if bytes_read < chunk_bytes {
            break;
        }
    }

    drop(stdout);

    if cancel.load(Ordering::SeqCst) {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(handle) = stderr_handle {
            let _ = handle.join();
        }
        return Err(CutError::Cancelled);
    }

    let status = child.wait().map_err(|err| CutError::io(source_path, err))?;

    let stderr_text = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();

    if !status.success() {
        let trimmed = stderr_text.trim();
        let reason = if trimmed.is_empty() {
            format!("ffmpeg audio decode exited with status {status}")
        } else {
            format!("ffmpeg audio decode exited with status {status}: {trimmed}")
        };
        return Err(CutError::io(
            source_path,
            io::Error::new(io::ErrorKind::Other, reason),
        ));
    }

    let decoded_duration_secs = total_samples as f64 / ANALYSIS_SAMPLE_RATE as f64;
    apply_end_click_tail_mask(&mut windows, decoded_duration_secs);

    Ok(windows)
}

/// Pure-Rust PCM audio analyzer operating on mono `f32` samples in `[-1.0, 1.0]`.
///
/// Splits `samples` into consecutive `window_secs` windows and computes RMS
/// loudness, Goertzel voice-band speech activity, and tail end-click flags.
pub fn analyze_pcm_samples(
    samples: &[f32],
    sample_rate: u32,
    window_secs: f64,
) -> Vec<AudioWindowMetrics> {
    if samples.is_empty() || sample_rate == 0 || !window_secs.is_finite() || window_secs <= 0.0 {
        return Vec::new();
    }

    let window_samples = ((sample_rate as f64 * window_secs).round() as usize).max(1);
    let mut state = AudioAnalyzerState::new(sample_rate);
    let mut windows = Vec::with_capacity(samples.len().div_ceil(window_samples));
    let mut offset: usize = 0;

    for chunk in samples.chunks(window_samples) {
        let start_secs = offset as f64 / sample_rate as f64;
        offset += chunk.len();
        let end_secs = offset as f64 / sample_rate as f64;
        windows.push(state.analyze_window(chunk, start_secs, end_secs));
    }

    let total_duration_secs = samples.len() as f64 / sample_rate as f64;
    apply_end_click_tail_mask(&mut windows, total_duration_secs);

    windows
}

/// Precomputed state and scratch buffers for per-window audio analysis.
struct AudioAnalyzerState {
    speech_subframe_len: usize,
    click_subframe_len: usize,
    hann_window: Vec<f64>,
    low_coeffs: Vec<f64>,
    speech_coeffs: Vec<f64>,
    high_coeffs: Vec<f64>,
    windowed_buf: Vec<f64>,
}

impl AudioAnalyzerState {
    /// Creates reusable filter-bank state for the given sample rate.
    fn new(sample_rate: u32) -> Self {
        let speech_subframe_len =
            ((sample_rate as f64 * SPEECH_SUBFRAME_SECS).round() as usize).max(1);
        let click_subframe_len =
            ((sample_rate as f64 * CLICK_SUBFRAME_SECS).round() as usize).max(1);
        let hann_window = build_hann_window(speech_subframe_len);
        let low_coeffs = build_goertzel_coeffs(&LOW_BAND_HZ, sample_rate);
        let speech_coeffs = build_goertzel_coeffs(&SPEECH_BAND_HZ, sample_rate);
        let high_coeffs = build_goertzel_coeffs(&HIGH_BAND_HZ, sample_rate);

        Self {
            speech_subframe_len,
            click_subframe_len,
            hann_window,
            low_coeffs,
            speech_coeffs,
            high_coeffs,
            windowed_buf: Vec::with_capacity(speech_subframe_len),
        }
    }

    /// Computes RMS, speech activity, and transient click candidate flag for one window.
    fn analyze_window(
        &mut self,
        samples: &[f32],
        start_secs: f64,
        end_secs: f64,
    ) -> AudioWindowMetrics {
        let (window_rms, window_peak) = compute_rms_and_peak(samples);
        let rms_db = rms_to_dbfs(window_rms);
        let speech_activity = self.detect_speech_activity(samples, rms_db);
        let click_candidate = if speech_activity {
            false
        } else {
            detect_click_transient(samples, window_rms, window_peak, self.click_subframe_len)
        };

        AudioWindowMetrics {
            start_secs,
            end_secs,
            audio_rms_db: Some(rms_db),
            speech_activity,
            end_click_detected: click_candidate,
        }
    }

    /// Detects sustained voice-band speech energy using a three-band Goertzel filter bank.
    fn detect_speech_activity(&mut self, samples: &[f32], window_rms_db: f32) -> bool {
        if window_rms_db <= SPEECH_FLOOR_DBFS || self.speech_coeffs.is_empty() {
            return false;
        }

        let mut total_subframes: usize = 0;
        let mut speech_subframes: usize = 0;
        let mut total_speech_energy: f64 = 0.0;
        let mut total_band_energy: f64 = 0.0;

        for subframe in samples.chunks(self.speech_subframe_len) {
            if subframe.len() < MIN_SPEECH_SUBFRAME_SAMPLES {
                continue;
            }
            total_subframes += 1;

            let (sf_rms, _) = compute_rms_and_peak(subframe);
            if rms_to_dbfs(sf_rms) <= SPEECH_FLOOR_DBFS {
                continue;
            }

            self.apply_hann_into_buf(subframe);

            let norm = (subframe.len() as f64).powi(2);
            let e_low = mean_band_power(&self.windowed_buf, &self.low_coeffs) / norm;
            let e_speech = mean_band_power(&self.windowed_buf, &self.speech_coeffs) / norm;
            let e_high = mean_band_power(&self.windowed_buf, &self.high_coeffs) / norm;
            let e_total = e_low + e_speech + e_high;

            if e_total > 0.0 {
                total_speech_energy += e_speech;
                total_band_energy += e_total;
                if (e_speech / e_total) >= SPEECH_BAND_RATIO_THRESHOLD {
                    speech_subframes += 1;
                }
            }
        }

        if total_subframes == 0 || total_band_energy <= 0.0 {
            return false;
        }

        let window_ratio = total_speech_energy / total_band_energy;
        let sustained_fraction = speech_subframes as f64 / total_subframes as f64;

        window_ratio >= SPEECH_BAND_RATIO_THRESHOLD
            && sustained_fraction >= SPEECH_SUSTAINED_FRACTION_THRESHOLD
    }

    /// Applies a Hann window to `subframe` and stores the result in `self.windowed_buf`.
    fn apply_hann_into_buf(&mut self, subframe: &[f32]) {
        self.windowed_buf.clear();
        if subframe.len() == self.hann_window.len() {
            for (&sample, &weight) in subframe.iter().zip(self.hann_window.iter()) {
                let s = if sample.is_finite() {
                    sample as f64
                } else {
                    0.0
                };
                self.windowed_buf.push(s * weight);
            }
        } else {
            let denom = (subframe.len().saturating_sub(1)).max(1) as f64;
            for (idx, &sample) in subframe.iter().enumerate() {
                let s = if sample.is_finite() {
                    sample as f64
                } else {
                    0.0
                };
                let weight = 0.5 * (1.0 - (2.0 * PI * idx as f64 / denom).cos());
                self.windowed_buf.push(s * weight);
            }
        }
    }
}

/// Clears `end_click_detected` for all windows that end before the last `2.0s` of audio.
fn apply_end_click_tail_mask(windows: &mut [AudioWindowMetrics], total_duration_secs: f64) {
    let tail_start = (total_duration_secs - END_CLICK_TAIL_SECS).max(0.0);
    for window in windows {
        if window.end_secs <= tail_start {
            window.end_click_detected = false;
        }
    }
}

/// Detects a brief, high-crest mechanical click transient within a non-speech window.
fn detect_click_transient(
    samples: &[f32],
    window_rms: f32,
    window_peak: f32,
    click_subframe_len: usize,
) -> bool {
    if samples.is_empty() || window_peak <= CLICK_PEAK_THRESHOLD {
        return false;
    }

    let subframe_len = click_subframe_len.max(1);
    let mut sf_rms_values = Vec::with_capacity(samples.len().div_ceil(subframe_len));
    let mut sf_peaks = Vec::with_capacity(samples.len().div_ceil(subframe_len));

    for subframe in samples.chunks(subframe_len) {
        let (sf_rms, sf_peak) = compute_rms_and_peak(subframe);
        sf_rms_values.push(sf_rms);
        sf_peaks.push(sf_peak);
    }

    let median_sf_rms = median_f32(&mut sf_rms_values);
    let reference_rms = median_sf_rms.min(window_rms);
    let crest_threshold = CLICK_CREST_FACTOR * reference_rms;

    if window_peak < crest_threshold {
        return false;
    }

    let loud_subframes = sf_peaks
        .iter()
        .filter(|&&peak| peak > CLICK_PEAK_THRESHOLD && peak >= crest_threshold)
        .count();

    (1..=CLICK_MAX_LOUD_SUBFRAMES).contains(&loud_subframes)
}

/// Computes `(rms, peak)` over a slice of audio samples, ignoring non-finite values.
fn compute_rms_and_peak(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }

    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f32;
    for &sample in samples {
        if sample.is_finite() {
            let abs = sample.abs();
            if abs > peak {
                peak = abs;
            }
            let s = sample as f64;
            sum_sq += s * s;
        }
    }

    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    (rms, peak)
}

/// Converts linear RMS amplitude to dBFS, clamped to `[-96.0, 0.0]`.
fn rms_to_dbfs(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return MIN_DBFS;
    }
    let db = 20.0 * rms.log10();
    if !db.is_finite() {
        MIN_DBFS
    } else {
        db.clamp(MIN_DBFS, MAX_DBFS)
    }
}

/// Builds a Hann window of length `len`.
fn build_hann_window(len: usize) -> Vec<f64> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let denom = (len - 1) as f64;
    (0..len)
        .map(|idx| 0.5 * (1.0 - (2.0 * PI * idx as f64 / denom).cos()))
        .collect()
}

/// Precomputes Goertzel recursion coefficients (`2 * cos(omega)`) for frequencies below Nyquist.
fn build_goertzel_coeffs(freqs_hz: &[f64], sample_rate: u32) -> Vec<f64> {
    let nyquist = sample_rate as f64 * 0.5;
    freqs_hz
        .iter()
        .copied()
        .filter(|&freq| freq > 0.0 && freq < nyquist)
        .map(|freq| {
            let omega = 2.0 * PI * freq / sample_rate as f64;
            2.0 * omega.cos()
        })
        .collect()
}

/// Computes the mean Goertzel squared-magnitude power across a band's probe coefficients.
fn mean_band_power(windowed_samples: &[f64], coeffs: &[f64]) -> f64 {
    if coeffs.is_empty() || windowed_samples.is_empty() {
        return 0.0;
    }

    let total: f64 = coeffs
        .iter()
        .map(|&coeff| goertzel_power(windowed_samples, coeff))
        .sum();

    total / coeffs.len() as f64
}

/// Evaluates the Goertzel filter squared-magnitude response for a single frequency coefficient.
fn goertzel_power(windowed_samples: &[f64], coeff: f64) -> f64 {
    let mut s_prev = 0.0_f64;
    let mut s_prev2 = 0.0_f64;

    for &sample in windowed_samples {
        let s = sample + coeff * s_prev - s_prev2;
        s_prev2 = s_prev;
        s_prev = s;
    }

    (s_prev * s_prev + s_prev2 * s_prev2 - coeff * s_prev * s_prev2).max(0.0)
}

/// Computes the median of `values` in place using total float ordering.
fn median_f32(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        0.5 * (values[mid - 1] + values[mid])
    }
}

/// Reads from `reader` until `buf` is full or EOF is reached, retrying on `Interrupted`.
fn read_full_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_wave(freq_hz: f64, amplitude: f32, duration_secs: f64, sample_rate: u32) -> Vec<f32> {
        let len = (duration_secs * sample_rate as f64).round() as usize;
        (0..len)
            .map(|i| {
                let t = i as f64 / sample_rate as f64;
                amplitude * (2.0 * PI * freq_hz * t).sin() as f32
            })
            .collect()
    }

    #[test]
    fn analyzes_digital_silence() {
        let samples = vec![0.0_f32; ANALYSIS_SAMPLE_RATE as usize * 2];
        let windows = analyze_pcm_samples(&samples, ANALYSIS_SAMPLE_RATE, 0.5);

        assert_eq!(windows.len(), 4);
        for w in &windows {
            let db = w.audio_rms_db.expect("silence window should have RMS dB");
            assert!((db - MIN_DBFS).abs() < 0.01, "expected ~-96 dBFS, got {db}");
            assert!(!w.speech_activity, "silence must not trigger speech");
            assert!(!w.end_click_detected, "silence must not trigger end click");
        }
    }

    #[test]
    fn rejects_low_frequency_wind_rumble_as_speech() {
        // 100 Hz sine at ~-18 dBFS (peak amplitude = 10^(-18/20) * sqrt(2) ≈ 0.178)
        let samples = sine_wave(100.0, 0.178, 2.0, ANALYSIS_SAMPLE_RATE);
        let windows = analyze_pcm_samples(&samples, ANALYSIS_SAMPLE_RATE, 0.5);

        assert_eq!(windows.len(), 4);
        for w in &windows {
            let db = w.audio_rms_db.expect("rumble window should have RMS dB");
            assert!(
                (db - (-18.0)).abs() < 1.0,
                "expected ~-18 dBFS for rumble, got {db}"
            );
            assert!(
                !w.speech_activity,
                "100 Hz wind rumble must not be classified as speech"
            );
            assert!(
                !w.end_click_detected,
                "steady rumble must not be classified as end click"
            );
        }
    }

    #[test]
    fn detects_sustained_voice_band_multi_tone_signal() {
        let duration_secs = 2.0;
        let len = (duration_secs * ANALYSIS_SAMPLE_RATE as f64).round() as usize;
        // Target RMS = -18 dBFS -> linear RMS ≈ 0.12589.
        // Sum of 3 orthogonal unit sines has RMS = sqrt(3/2) ≈ 1.22474.
        let target_rms = 10.0_f64.powf(-18.0 / 20.0);
        let per_tone_amp = (target_rms / (1.5_f64).sqrt()) as f32;

        let samples: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f64 / ANALYSIS_SAMPLE_RATE as f64;
                let s = (2.0 * PI * 400.0 * t).sin()
                    + (2.0 * PI * 1000.0 * t).sin()
                    + (2.0 * PI * 2200.0 * t).sin();
                per_tone_amp * s as f32
            })
            .collect();

        let windows = analyze_pcm_samples(&samples, ANALYSIS_SAMPLE_RATE, 0.5);

        assert_eq!(windows.len(), 4);
        for w in &windows {
            let db = w.audio_rms_db.expect("speech window should have RMS dB");
            assert!(
                (db - (-18.0)).abs() < 1.0,
                "expected ~-18 dBFS for speech signal, got {db}"
            );
            assert!(
                w.speech_activity,
                "sustained 400+1000+2200 Hz signal should trigger speech_activity"
            );
            assert!(
                !w.end_click_detected,
                "sustained speech must not trigger end_click_detected"
            );
        }
    }

    #[test]
    fn detects_short_impulse_click_near_clip_end_only() {
        let duration_secs = 4.0;
        let total_samples = (duration_secs * ANALYSIS_SAMPLE_RATE as f64).round() as usize;
        let mut samples = vec![0.0_f32; total_samples];

        // 15 ms high-amplitude impulse near the end (at 3.70s..3.715s -> inside last 2.0s).
        let click_len = (0.015 * ANALYSIS_SAMPLE_RATE as f64).round() as usize;
        let late_start = (3.70 * ANALYSIS_SAMPLE_RATE as f64).round() as usize;
        for i in 0..click_len {
            let t = i as f64 / ANALYSIS_SAMPLE_RATE as f64;
            samples[late_start + i] = 0.8 * (2.0 * PI * 1500.0 * t).sin() as f32;
        }

        // Identical 15 ms impulse early in the clip (at 0.20s -> outside last 2.0s).
        let early_start = (0.20 * ANALYSIS_SAMPLE_RATE as f64).round() as usize;
        for i in 0..click_len {
            let t = i as f64 / ANALYSIS_SAMPLE_RATE as f64;
            samples[early_start + i] = 0.8 * (2.0 * PI * 1500.0 * t).sin() as f32;
        }

        let windows = analyze_pcm_samples(&samples, ANALYSIS_SAMPLE_RATE, 0.5);
        assert_eq!(windows.len(), 8);

        // Early impulse window [0.0, 0.5] is outside the last 2.0s tail.
        assert!(
            !windows[0].end_click_detected,
            "early impulse outside tail must not trigger end_click_detected"
        );
        assert!(
            !windows[0].speech_activity,
            "brief 15 ms impulse must not trigger speech_activity"
        );

        // Late impulse window [3.5, 4.0] is inside the last 2.0s tail.
        assert!(
            windows[7].end_click_detected,
            "15 ms high-amplitude impulse near clip end should trigger end_click_detected"
        );
        assert!(
            !windows[7].speech_activity,
            "brief 15 ms impulse near clip end must not trigger speech_activity"
        );
    }

    #[test]
    fn handles_empty_and_invalid_inputs_gracefully() {
        assert!(analyze_pcm_samples(&[], ANALYSIS_SAMPLE_RATE, 0.5).is_empty());
        assert!(analyze_pcm_samples(&[0.0; 100], 0, 0.5).is_empty());
        assert!(analyze_pcm_samples(&[0.0; 100], ANALYSIS_SAMPLE_RATE, 0.0).is_empty());
        assert!(analyze_pcm_samples(&[0.0; 100], ANALYSIS_SAMPLE_RATE, -1.0).is_empty());
        assert!(analyze_pcm_samples(&[0.0; 100], ANALYSIS_SAMPLE_RATE, f64::NAN).is_empty());
    }
}
