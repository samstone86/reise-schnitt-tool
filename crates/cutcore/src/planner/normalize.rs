//! Per-clip original audio (O-Ton) loudness normalization.
//!
//! Computes deterministic dB gain offsets exported via FCPXML `<adjust-volume>`
//! so clips play at a consistent RMS loudness without amplifying near-silent
//! noise floors.

use crate::models::{AudioNormalizationRules, Clip, TimeRange};

/// Minimum window RMS loudness (in dBFS) considered active non-silent audio.
pub const ACTIVE_AUDIO_FLOOR_DB: f32 = -60.0;

/// Minimum absolute gain adjustment (in dB) worth exporting to FCPXML.
pub const MIN_MEANINGFUL_GAIN_DB: f32 = 0.1;

/// Computes the volume adjustment in dB for `clip` over `selected_range`.
///
/// Returns `None` when normalization is disabled, the clip has no audio stream,
/// no active non-silent RMS measurement (`> ACTIVE_AUDIO_FLOOR_DB`) is
/// available, or the rounded gain magnitude is below [`MIN_MEANINGFUL_GAIN_DB`].
pub fn compute_clip_gain_db(
    clip: &Clip,
    selected_range: TimeRange,
    rules: &AudioNormalizationRules,
) -> Option<f32> {
    if !rules.enabled
        || !rules.target_rms_db.is_finite()
        || !rules.max_gain_db.is_finite()
        || clip.metadata.as_ref().is_some_and(|m| !m.has_audio)
    {
        return None;
    }

    let measured_db = measure_selected_rms_db(clip, selected_range).or_else(|| {
        clip.analysis
            .as_ref()
            .and_then(|a| a.mean_audio_rms_db)
            .filter(|rms| rms.is_finite() && *rms > ACTIVE_AUDIO_FLOOR_DB)
    })?;

    let max_gain = rules.max_gain_db.abs();
    let raw_gain = rules.target_rms_db - measured_db;
    let clamped = raw_gain.clamp(-max_gain, max_gain);
    let rounded = (clamped * 10.0).round() / 10.0;

    if !rounded.is_finite() || rounded.abs() < MIN_MEANINGFUL_GAIN_DB {
        None
    } else {
        Some(rounded)
    }
}

fn measure_selected_rms_db(clip: &Clip, selected_range: TimeRange) -> Option<f32> {
    if !selected_range.is_valid() || selected_range.duration_secs() <= 0.0 {
        return None;
    }

    let analysis = clip.analysis.as_ref()?;
    let mut sum = 0.0f64;
    let mut count = 0usize;

    for w in &analysis.windows {
        if !w.start_secs.is_finite() || !w.end_secs.is_finite() || w.end_secs <= w.start_secs {
            continue;
        }
        if w.end_secs > selected_range.start_secs && w.start_secs < selected_range.end_secs {
            if let Some(rms) = w.audio_rms_db {
                if rms.is_finite() && rms > ACTIVE_AUDIO_FLOOR_DB {
                    sum += f64::from(rms);
                    count += 1;
                }
            }
        }
    }

    if count > 0 {
        Some((sum / count as f64) as f32)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        AnalysisCacheKey, ClipAnalysis, ClipDecision, MediaMetadata, Orientation,
        TimeWindowMetrics,
    };
    use std::path::PathBuf;

    fn make_metadata(has_audio: bool) -> MediaMetadata {
        MediaMetadata {
            duration_secs: 4.0,
            fps_num: 25,
            fps_den: 1,
            width: 3840,
            height: 2160,
            rotation: 0,
            orientation: Orientation::Landscape,
            codec: "hevc".to_string(),
            bit_depth: Some(10),
            is_hdr: false,
            has_audio,
            audio_sample_rate: if has_audio { Some(48_000) } else { None },
            audio_channels: if has_audio { Some(2) } else { None },
            creation_time: None,
            camera_model: None,
            gps: None,
        }
    }

    fn make_window(start_secs: f64, end_secs: f64, rms_db: Option<f32>) -> TimeWindowMetrics {
        TimeWindowMetrics {
            start_secs,
            end_secs,
            sharpness: 0.80,
            mean_luma: 0.50,
            clipped_black_ratio: 0.0,
            clipped_white_ratio: 0.0,
            shake_score: 0.10,
            motion_amount: 0.20,
            is_black: false,
            is_freeze: false,
            scene_change: false,
            audio_rms_db: rms_db,
            speech_activity: false,
            end_click_detected: false,
            quality_score: 0.85,
        }
    }

    fn make_clip(
        has_audio: bool,
        windows: Vec<TimeWindowMetrics>,
        mean_audio_rms_db: Option<f32>,
    ) -> Clip {
        let source_path = PathBuf::from("/clips/audio.mp4");
        let cache_key = AnalysisCacheKey {
            source_path: source_path.clone(),
            file_size: 20_000,
            modified_unix_secs: 1_720_000_000,
        };
        Clip {
            id: "clip-audio".to_string(),
            source_path,
            file_size: 20_000,
            modified_unix_secs: 1_720_000_000,
            metadata: Some(make_metadata(has_audio)),
            thumbnails: Vec::new(),
            analysis: Some(ClipAnalysis {
                cache_key,
                window_secs: 1.0,
                windows,
                overall_score: 0.85,
                mean_audio_rms_db,
            }),
            decision: ClipDecision::Keep,
            user_overridden: false,
            rejection_reasons: Vec::new(),
            timeline_index: None,
            source_bounds: None,
            probe_error: None,
        }
    }

    fn full_range() -> TimeRange {
        TimeRange {
            start_secs: 0.0,
            end_secs: 4.0,
        }
    }

    #[test]
    fn boosts_quiet_clip_and_attenuates_loud_clip_to_target_minus_18_db() {
        let rules = AudioNormalizationRules::default(); // target -18.0 dB, max ±15.0 dB

        // Quiet clip: mean -24.0 dB -> +6.0 dB boost.
        let quiet = make_clip(
            true,
            vec![
                make_window(0.0, 2.0, Some(-25.0)),
                make_window(2.0, 4.0, Some(-23.0)),
            ],
            Some(-24.0),
        );
        let boost = compute_clip_gain_db(&quiet, full_range(), &rules).expect("boost gain");
        assert!((boost - 6.0).abs() < 1e-5);

        // Loud clip: mean -11.5 dB -> -6.5 dB attenuation.
        let loud = make_clip(
            true,
            vec![
                make_window(0.0, 2.0, Some(-11.0)),
                make_window(2.0, 4.0, Some(-12.0)),
            ],
            Some(-11.5),
        );
        let atten = compute_clip_gain_db(&loud, full_range(), &rules).expect("attenuation gain");
        assert!((atten - (-6.5)).abs() < 1e-5);
    }

    #[test]
    fn clamps_gain_to_plus_minus_max_gain_db() {
        let rules = AudioNormalizationRules::default(); // target -18.0 dB, max ±15.0 dB

        // Very quiet (-45.0 dB) wants +27.0 dB -> clamped to +15.0 dB.
        let very_quiet = make_clip(
            true,
            vec![make_window(0.0, 4.0, Some(-45.0))],
            Some(-45.0),
        );
        let clamped_pos =
            compute_clip_gain_db(&very_quiet, full_range(), &rules).expect("clamped boost");
        assert!((clamped_pos - 15.0).abs() < 1e-5);

        // Very loud (-1.0 dB) wants -17.0 dB -> clamped to -15.0 dB.
        let very_loud = make_clip(
            true,
            vec![make_window(0.0, 4.0, Some(-1.0))],
            Some(-1.0),
        );
        let clamped_neg =
            compute_clip_gain_db(&very_loud, full_range(), &rules).expect("clamped attenuation");
        assert!((clamped_neg - (-15.0)).abs() < 1e-5);
    }

    #[test]
    fn returns_none_for_silent_clip_or_missing_rms() {
        let rules = AudioNormalizationRules::default();

        // Silent clip (-96 dB) is below ACTIVE_AUDIO_FLOOR_DB (-60 dB).
        let silent = make_clip(
            true,
            vec![make_window(0.0, 4.0, Some(-96.0))],
            Some(-96.0),
        );
        assert_eq!(compute_clip_gain_db(&silent, full_range(), &rules), None);

        // No RMS measurements at all.
        let no_rms = make_clip(true, vec![make_window(0.0, 4.0, None)], None);
        assert_eq!(compute_clip_gain_db(&no_rms, full_range(), &rules), None);
    }

    #[test]
    fn returns_none_when_no_audio_or_disabled_or_tiny_difference() {
        let rules = AudioNormalizationRules::default();

        // has_audio == false
        let muted = make_clip(
            false,
            vec![make_window(0.0, 4.0, Some(-24.0))],
            Some(-24.0),
        );
        assert_eq!(compute_clip_gain_db(&muted, full_range(), &rules), None);

        // enabled == false
        let mut disabled_rules = AudioNormalizationRules::default();
        disabled_rules.enabled = false;
        let normal = make_clip(
            true,
            vec![make_window(0.0, 4.0, Some(-24.0))],
            Some(-24.0),
        );
        assert_eq!(
            compute_clip_gain_db(&normal, full_range(), &disabled_rules),
            None
        );

        // Tiny difference (< 0.1 dB after rounding)
        let near_target = make_clip(
            true,
            vec![make_window(0.0, 4.0, Some(-18.04))],
            Some(-18.04),
        );
        assert_eq!(
            compute_clip_gain_db(&near_target, full_range(), &rules),
            None
        );
    }
}
