//! Quality scoring and automatic clip rejection decisions.
//!
//! Combines per-window visual and audio metrics into normalized `[0.0, 1.0]`
//! quality scores, aggregates clip-level metrics, and evaluates [`CutRules`]
//! while strictly preserving manual user overrides.

use std::cmp::Ordering;

use crate::analysis::audio::AudioWindowMetrics;
use crate::analysis::video::VideoWindowMetrics;
use crate::models::{
    AnalysisCacheKey, Clip, ClipAnalysis, ClipDecision, CutRules, RejectionReason,
    TimeWindowMetrics,
};

/// Minimum window RMS (in dBFS) considered active non-silent audio when
/// computing [`ClipAnalysis::mean_audio_rms_db`].
const ACTIVE_AUDIO_FLOOR_DB: f32 = -60.0;

/// Fraction of top-scoring windows averaged into [`ClipAnalysis::overall_score`].
const OVERALL_SCORE_TOP_FRACTION: f64 = 0.75;

/// Rejection threshold: fraction of black windows (`>= 70%`).
const MOSTLY_BLACK_RATIO_THRESHOLD: f32 = 0.70;

/// Rejection threshold: fraction of frozen windows (`>= 75%`).
const MOSTLY_FROZEN_RATIO_THRESHOLD: f32 = 0.75;

/// Rejection threshold: mean sharpness below this value is `TooBlurry`.
const TOO_BLURRY_SHARPNESS_THRESHOLD: f32 = 0.18;

/// Rejection threshold: mean shake score above this value is `TooShaky`.
const TOO_SHAKY_SCORE_THRESHOLD: f32 = 0.72;

/// Rejection threshold: mean luma below this value is `Underexposed`.
const UNDEREXPOSED_LUMA_THRESHOLD: f32 = 0.15;

/// Rejection threshold: mean clipped-black ratio above this value is `Underexposed`.
const UNDEREXPOSED_CLIPPED_BLACK_THRESHOLD: f32 = 0.45;

/// Rejection threshold: mean luma above this value is `Overexposed`.
const OVEREXPOSED_LUMA_THRESHOLD: f32 = 0.88;

/// Rejection threshold: mean clipped-white ratio above this value is `Overexposed`.
const OVEREXPOSED_CLIPPED_WHITE_THRESHOLD: f32 = 0.45;

/// Computes the normalized quality score (`0.0..=1.0`) for a single analysis window.
///
/// Black and frozen windows always score `0.0`. Otherwise the score is a
/// weighted sum of sharpness (`0.40`), exposure (`0.30`), and camera stability
/// (`0.30 * (1.0 - shake_score)`), clamped to `0.0..=1.0`.
pub fn compute_window_quality_score(w: &TimeWindowMetrics) -> f32 {
    if w.is_black || w.is_freeze {
        return 0.0;
    }

    let sharpness = sanitize_unit(w.sharpness);
    let shake = sanitize_unit(w.shake_score);
    let exposure_score =
        compute_exposure_score(w.mean_luma, w.clipped_black_ratio, w.clipped_white_ratio);

    let weighted = 0.40 * sharpness + 0.30 * exposure_score + 0.30 * (1.0 - shake);
    sanitize_unit(weighted)
}

/// Merges video and optional audio window metrics into a scored [`ClipAnalysis`].
///
/// - Each [`TimeWindowMetrics`] receives its computed `quality_score`.
/// - `overall_score` is the mean of the top 75% window scores (so brief bad
///   start/end edges do not unfairly reject an otherwise usable clip, while
///   mostly bad clips still score low). Empty clips score `0.0`.
/// - `mean_audio_rms_db` averages `audio_rms_db` over active non-silent windows
///   (`> -60.0 dBFS`), falling back to the mean of all available `Some` audio
///   windows, or `None` when no audio metrics are present.
pub fn merge_and_score_analysis(
    cache_key: AnalysisCacheKey,
    window_secs: f64,
    video_windows: &[VideoWindowMetrics],
    audio_windows: Option<&[AudioWindowMetrics]>,
) -> ClipAnalysis {
    let mut windows = Vec::with_capacity(video_windows.len());

    for (idx, vw) in video_windows.iter().enumerate() {
        let audio = audio_windows.and_then(|slice| slice.get(idx));
        let mut merged = TimeWindowMetrics {
            start_secs: vw.start_secs,
            end_secs: vw.end_secs,
            sharpness: sanitize_unit(vw.sharpness),
            mean_luma: sanitize_unit(vw.mean_luma),
            clipped_black_ratio: sanitize_unit(vw.clipped_black_ratio),
            clipped_white_ratio: sanitize_unit(vw.clipped_white_ratio),
            shake_score: sanitize_unit(vw.shake_score),
            motion_amount: sanitize_unit(vw.motion_amount),
            is_black: vw.is_black,
            is_freeze: vw.is_freeze,
            scene_change: vw.scene_change,
            audio_rms_db: audio.and_then(|a| a.audio_rms_db.filter(|v| v.is_finite())),
            speech_activity: audio.is_some_and(|a| a.speech_activity),
            end_click_detected: audio.is_some_and(|a| a.end_click_detected),
            quality_score: 0.0,
        };
        merged.quality_score = compute_window_quality_score(&merged);
        windows.push(merged);
    }

    let overall_score = compute_overall_score(&windows);
    let mean_audio_rms_db = if !windows.is_empty() {
        compute_mean_audio_rms_db(windows.iter().filter_map(|w| w.audio_rms_db))
    } else {
        audio_windows.and_then(|slice| {
            compute_mean_audio_rms_db(
                slice
                    .iter()
                    .filter_map(|a| a.audio_rms_db.filter(|v| v.is_finite())),
            )
        })
    };

    ClipAnalysis {
        cache_key,
        window_secs,
        windows,
        overall_score,
        mean_audio_rms_db,
        visual_signature: None,
    }
}

/// Evaluates [`CutRules`] against `clip` and updates `clip.rejection_reasons`
/// and (when not manually overridden) `clip.decision`.
///
/// Rejection reasons are populated in a deterministic, deduplicated order.
/// When `clip.user_overridden` is `true`, `clip.decision` is **never** modified.
/// When `clip.user_overridden` is `false`:
/// - Any rejection reason sets `clip.decision = ClipDecision::Rejected`.
/// - Zero rejection reasons restore `ClipDecision::Rejected` back to
///   `ClipDecision::Keep`, while preserving `ClipDecision::Favorite`.
pub fn evaluate_clip_decision(clip: &mut Clip, rules: &CutRules) {
    let mut reasons = Vec::new();

    if clip.metadata.is_none() {
        reasons.push(RejectionReason::ProbeFailed);
    }

    let effective_duration = clip
        .source_bounds
        .map(|bounds| bounds.duration_secs())
        .or_else(|| clip.metadata.as_ref().map(|meta| meta.duration_secs));

    if let Some(duration) = effective_duration {
        if !duration.is_finite() || duration < rules.min_clip_duration_secs {
            reasons.push(RejectionReason::TooShort);
        }
    }

    if let Some(analysis) = clip.analysis.as_ref() {
        if !analysis.windows.is_empty() {
            let count = analysis.windows.len() as f32;
            let mut black_count = 0usize;
            let mut freeze_count = 0usize;
            let mut sharpness_sum = 0.0f32;
            let mut shake_sum = 0.0f32;
            let mut luma_sum = 0.0f32;
            let mut clipped_black_sum = 0.0f32;
            let mut clipped_white_sum = 0.0f32;

            for w in &analysis.windows {
                if w.is_black {
                    black_count += 1;
                }
                if w.is_freeze {
                    freeze_count += 1;
                }
                sharpness_sum += sanitize_unit(w.sharpness);
                shake_sum += sanitize_unit(w.shake_score);
                luma_sum += sanitize_unit(w.mean_luma);
                clipped_black_sum += sanitize_unit(w.clipped_black_ratio);
                clipped_white_sum += sanitize_unit(w.clipped_white_ratio);
            }

            let black_ratio = black_count as f32 / count;
            let freeze_ratio = freeze_count as f32 / count;
            let mean_sharpness = sharpness_sum / count;
            let mean_shake = shake_sum / count;
            let mean_luma = luma_sum / count;
            let mean_clipped_black = clipped_black_sum / count;
            let mean_clipped_white = clipped_white_sum / count;

            if black_ratio >= MOSTLY_BLACK_RATIO_THRESHOLD {
                reasons.push(RejectionReason::MostlyBlack);
            }
            if freeze_ratio >= MOSTLY_FROZEN_RATIO_THRESHOLD {
                reasons.push(RejectionReason::MostlyFrozen);
            }
            if mean_sharpness < TOO_BLURRY_SHARPNESS_THRESHOLD {
                reasons.push(RejectionReason::TooBlurry);
            }
            if mean_shake > TOO_SHAKY_SCORE_THRESHOLD {
                reasons.push(RejectionReason::TooShaky);
            }
            if mean_luma < UNDEREXPOSED_LUMA_THRESHOLD
                || mean_clipped_black > UNDEREXPOSED_CLIPPED_BLACK_THRESHOLD
            {
                reasons.push(RejectionReason::Underexposed);
            }
            if mean_luma > OVEREXPOSED_LUMA_THRESHOLD
                || mean_clipped_white > OVEREXPOSED_CLIPPED_WHITE_THRESHOLD
            {
                reasons.push(RejectionReason::Overexposed);
            }
            if !analysis.overall_score.is_finite()
                || analysis.overall_score < rules.min_quality_score
            {
                reasons.push(RejectionReason::LowOverallQuality);
            }
        }
    }

    clip.rejection_reasons = reasons;

    if !clip.user_overridden {
        if !clip.rejection_reasons.is_empty() {
            clip.decision = ClipDecision::Rejected;
        } else if clip.decision == ClipDecision::Rejected {
            clip.decision = ClipDecision::Keep;
        }
    }
}

fn compute_exposure_score(
    mean_luma: f32,
    clipped_black_ratio: f32,
    clipped_white_ratio: f32,
) -> f32 {
    let luma = sanitize_unit(mean_luma);
    let clip_penalty =
        (sanitize_unit(clipped_black_ratio) + sanitize_unit(clipped_white_ratio)).clamp(0.0, 1.0);

    let luma_penalty = if luma < UNDEREXPOSED_LUMA_THRESHOLD {
        ((UNDEREXPOSED_LUMA_THRESHOLD - luma) / UNDEREXPOSED_LUMA_THRESHOLD).clamp(0.0, 1.0)
    } else if luma > OVEREXPOSED_LUMA_THRESHOLD {
        ((luma - OVEREXPOSED_LUMA_THRESHOLD) / (1.0 - OVEREXPOSED_LUMA_THRESHOLD)).clamp(0.0, 1.0)
    } else {
        0.0
    };

    (1.0 - 0.85 * clip_penalty - 0.65 * luma_penalty).clamp(0.0, 1.0)
}

fn compute_overall_score(windows: &[TimeWindowMetrics]) -> f32 {
    if windows.is_empty() {
        return 0.0;
    }

    let mut scores: Vec<f32> = windows
        .iter()
        .map(|w| sanitize_unit(w.quality_score))
        .collect();
    scores.sort_by(|a, b| b.partial_cmp(a).unwrap_or(Ordering::Equal));

    let keep_count = ((scores.len() as f64) * OVERALL_SCORE_TOP_FRACTION)
        .ceil()
        .clamp(1.0, scores.len() as f64) as usize;

    let sum: f32 = scores[..keep_count].iter().copied().sum();
    (sum / keep_count as f32).clamp(0.0, 1.0)
}

fn compute_mean_audio_rms_db<I>(rms_values: I) -> Option<f32>
where
    I: IntoIterator<Item = f32>,
{
    let mut active_sum = 0.0f64;
    let mut active_count = 0usize;
    let mut all_sum = 0.0f64;
    let mut all_count = 0usize;

    for db in rms_values {
        if !db.is_finite() {
            continue;
        }
        all_sum += f64::from(db);
        all_count += 1;
        if db > ACTIVE_AUDIO_FLOOR_DB {
            active_sum += f64::from(db);
            active_count += 1;
        }
    }

    if active_count > 0 {
        Some((active_sum / active_count as f64) as f32)
    } else if all_count > 0 {
        Some((all_sum / all_count as f64) as f32)
    } else {
        None
    }
}

fn sanitize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{MediaMetadata, Orientation, TimeRange};
    use std::path::PathBuf;

    fn sample_cache_key() -> AnalysisCacheKey {
        AnalysisCacheKey {
            source_path: PathBuf::from("/clips/sample.mp4"),
            file_size: 1_000_000,
            modified_unix_secs: 1_720_000_000,
        }
    }

    fn good_video_window(start: f64, end: f64) -> VideoWindowMetrics {
        VideoWindowMetrics {
            start_secs: start,
            end_secs: end,
            sharpness: 0.80,
            mean_luma: 0.50,
            clipped_black_ratio: 0.01,
            clipped_white_ratio: 0.01,
            shake_score: 0.10,
            motion_amount: 0.25,
            is_black: false,
            is_freeze: false,
            scene_change: false,
        }
    }

    fn good_audio_window(start: f64, end: f64, rms_db: f32) -> AudioWindowMetrics {
        AudioWindowMetrics {
            start_secs: start,
            end_secs: end,
            audio_rms_db: Some(rms_db),
            speech_activity: false,
            end_click_detected: false,
        }
    }

    fn sample_metadata(duration_secs: f64) -> MediaMetadata {
        MediaMetadata {
            duration_secs,
            fps_num: 25,
            fps_den: 1,
            width: 3840,
            height: 2160,
            rotation: 0,
            orientation: Orientation::Landscape,
            codec: "hevc".to_string(),
            bit_depth: Some(10),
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
        }
    }

    fn make_clip(metadata: Option<MediaMetadata>, analysis: Option<ClipAnalysis>) -> Clip {
        let key = sample_cache_key();
        Clip {
            id: "clip-1".to_string(),
            source_path: key.source_path,
            file_size: key.file_size,
            modified_unix_secs: key.modified_unix_secs,
            metadata,
            thumbnails: Vec::new(),
            analysis,
            decision: ClipDecision::Keep,
            user_overridden: false,
            rejection_reasons: Vec::new(),
            timeline_index: None,
            source_bounds: None,
            probe_error: None,
        }
    }

    #[test]
    fn window_quality_score_handles_good_black_freeze_and_bad_exposure() {
        let good = TimeWindowMetrics {
            start_secs: 0.0,
            end_secs: 0.5,
            sharpness: 1.0,
            mean_luma: 0.5,
            clipped_black_ratio: 0.0,
            clipped_white_ratio: 0.0,
            shake_score: 0.0,
            motion_amount: 0.2,
            is_black: false,
            is_freeze: false,
            scene_change: false,
            audio_rms_db: None,
            speech_activity: false,
            end_click_detected: false,
            quality_score: 0.0,
        };
        assert!((compute_window_quality_score(&good) - 1.0).abs() < 1e-6);

        let mut black = good.clone();
        black.is_black = true;
        assert_eq!(compute_window_quality_score(&black), 0.0);

        let mut frozen = good.clone();
        frozen.is_freeze = true;
        assert_eq!(compute_window_quality_score(&frozen), 0.0);

        let mut overexposed = good.clone();
        overexposed.mean_luma = 0.96;
        overexposed.clipped_white_ratio = 0.70;
        let over_score = compute_window_quality_score(&overexposed);
        assert!(
            over_score < 0.75,
            "overexposed score should be penalized: {over_score}"
        );

        let mut shaky_blurry = good;
        shaky_blurry.sharpness = 0.1;
        shaky_blurry.shake_score = 0.9;
        let sb_score = compute_window_quality_score(&shaky_blurry);
        assert!(
            sb_score < 0.40,
            "shaky+blurry score should be low: {sb_score}"
        );
    }

    #[test]
    fn merge_and_score_uses_top_75_percent_and_active_audio_rms() {
        let mut video = vec![
            good_video_window(0.0, 0.5),
            good_video_window(0.5, 1.0),
            good_video_window(1.0, 1.5),
            good_video_window(1.5, 2.0),
        ];
        // Make the last window a black edge; top 75% (3 of 4) should ignore it.
        video[3].is_black = true;

        let audio = vec![
            good_audio_window(0.0, 0.5, -20.0),
            good_audio_window(0.5, 1.0, -16.0),
            good_audio_window(1.0, 1.5, -90.0), // silent, ignored when active windows exist
            good_audio_window(1.5, 2.0, -80.0), // silent
        ];

        let analysis = merge_and_score_analysis(sample_cache_key(), 0.5, &video, Some(&audio));
        assert_eq!(analysis.windows.len(), 4);
        assert_eq!(analysis.windows[3].quality_score, 0.0);

        let expected_good_score = analysis.windows[0].quality_score;
        assert!(
            (analysis.overall_score - expected_good_score).abs() < 1e-5,
            "top 75% should exclude single bad edge: overall={}, good={}",
            analysis.overall_score,
            expected_good_score
        );

        let mean_rms = analysis.mean_audio_rms_db.expect("mean audio rms");
        assert!((mean_rms - (-18.0)).abs() < 1e-4);
    }

    #[test]
    fn merge_and_score_handles_empty_and_all_silent_audio() {
        let empty = merge_and_score_analysis(sample_cache_key(), 0.5, &[], None);
        assert_eq!(empty.overall_score, 0.0);
        assert_eq!(empty.mean_audio_rms_db, None);

        let video = vec![good_video_window(0.0, 0.5), good_video_window(0.5, 1.0)];
        let silent_audio = vec![
            good_audio_window(0.0, 0.5, -80.0),
            good_audio_window(0.5, 1.0, -90.0),
        ];
        let analysis =
            merge_and_score_analysis(sample_cache_key(), 0.5, &video, Some(&silent_audio));
        let mean_rms = analysis.mean_audio_rms_db.expect("fallback silent rms");
        assert!((mean_rms - (-85.0)).abs() < 1e-4);
    }

    #[test]
    fn evaluate_detects_probe_failed_and_too_short() {
        let rules = CutRules::default();

        let mut unprobed = make_clip(None, None);
        evaluate_clip_decision(&mut unprobed, &rules);
        assert_eq!(
            unprobed.rejection_reasons,
            vec![RejectionReason::ProbeFailed]
        );
        assert_eq!(unprobed.decision, ClipDecision::Rejected);

        let mut short_clip = make_clip(Some(sample_metadata(1.2)), None);
        evaluate_clip_decision(&mut short_clip, &rules);
        assert_eq!(
            short_clip.rejection_reasons,
            vec![RejectionReason::TooShort]
        );
        assert_eq!(short_clip.decision, ClipDecision::Rejected);

        // source_bounds overrides metadata duration when present.
        let mut bounded_short = make_clip(Some(sample_metadata(10.0)), None);
        bounded_short.source_bounds = Some(TimeRange {
            start_secs: 2.0,
            end_secs: 3.5,
        });
        evaluate_clip_decision(&mut bounded_short, &rules);
        assert_eq!(
            bounded_short.rejection_reasons,
            vec![RejectionReason::TooShort]
        );
    }

    #[test]
    fn evaluate_detects_all_quality_rejection_reasons() {
        let rules = CutRules::default();

        // MostlyBlack (>= 70%)
        let mut black_windows = vec![good_video_window(0.0, 0.5); 10];
        for w in &mut black_windows[..7] {
            w.is_black = true;
        }
        let mut clip = make_clip(
            Some(sample_metadata(5.0)),
            Some(merge_and_score_analysis(
                sample_cache_key(),
                0.5,
                &black_windows,
                None,
            )),
        );
        evaluate_clip_decision(&mut clip, &rules);
        assert!(clip
            .rejection_reasons
            .contains(&RejectionReason::MostlyBlack));
        assert_eq!(clip.decision, ClipDecision::Rejected);

        // MostlyFrozen (>= 75%)
        let mut frozen_windows = vec![good_video_window(0.0, 0.5); 4];
        for w in &mut frozen_windows[..3] {
            w.is_freeze = true;
        }
        let mut clip = make_clip(
            Some(sample_metadata(5.0)),
            Some(merge_and_score_analysis(
                sample_cache_key(),
                0.5,
                &frozen_windows,
                None,
            )),
        );
        evaluate_clip_decision(&mut clip, &rules);
        assert!(clip
            .rejection_reasons
            .contains(&RejectionReason::MostlyFrozen));

        // TooBlurry (< 0.18)
        let mut blurry = good_video_window(0.0, 0.5);
        blurry.sharpness = 0.10;
        let mut clip = make_clip(
            Some(sample_metadata(5.0)),
            Some(merge_and_score_analysis(
                sample_cache_key(),
                0.5,
                &[blurry],
                None,
            )),
        );
        evaluate_clip_decision(&mut clip, &rules);
        assert!(clip.rejection_reasons.contains(&RejectionReason::TooBlurry));

        // TooShaky (> 0.72)
        let mut shaky = good_video_window(0.0, 0.5);
        shaky.shake_score = 0.85;
        let mut clip = make_clip(
            Some(sample_metadata(5.0)),
            Some(merge_and_score_analysis(
                sample_cache_key(),
                0.5,
                &[shaky],
                None,
            )),
        );
        evaluate_clip_decision(&mut clip, &rules);
        assert!(clip.rejection_reasons.contains(&RejectionReason::TooShaky));

        // Underexposed (luma < 0.15 or clipped_black > 0.45)
        let mut under = good_video_window(0.0, 0.5);
        under.mean_luma = 0.10;
        let mut clip = make_clip(
            Some(sample_metadata(5.0)),
            Some(merge_and_score_analysis(
                sample_cache_key(),
                0.5,
                &[under],
                None,
            )),
        );
        evaluate_clip_decision(&mut clip, &rules);
        assert!(clip
            .rejection_reasons
            .contains(&RejectionReason::Underexposed));

        // Overexposed (luma > 0.88 or clipped_white > 0.45)
        let mut over = good_video_window(0.0, 0.5);
        over.clipped_white_ratio = 0.55;
        let mut clip = make_clip(
            Some(sample_metadata(5.0)),
            Some(merge_and_score_analysis(
                sample_cache_key(),
                0.5,
                &[over],
                None,
            )),
        );
        evaluate_clip_decision(&mut clip, &rules);
        assert!(clip
            .rejection_reasons
            .contains(&RejectionReason::Overexposed));

        // LowOverallQuality
        let strict_rules = CutRules {
            min_quality_score: 0.95,
            ..Default::default()
        };
        let mut clip = make_clip(
            Some(sample_metadata(5.0)),
            Some(merge_and_score_analysis(
                sample_cache_key(),
                0.5,
                &[good_video_window(0.0, 0.5)],
                None,
            )),
        );
        evaluate_clip_decision(&mut clip, &strict_rules);
        assert_eq!(
            clip.rejection_reasons,
            vec![RejectionReason::LowOverallQuality]
        );
    }

    #[test]
    fn evaluate_preserves_user_overridden_and_favorite_and_restores_keep() {
        let rules = CutRules::default();

        // User-overridden Favorite stays Favorite even when clip has rejection reasons.
        let mut overridden_fav = make_clip(Some(sample_metadata(0.5)), None);
        overridden_fav.decision = ClipDecision::Favorite;
        overridden_fav.user_overridden = true;
        evaluate_clip_decision(&mut overridden_fav, &rules);
        assert_eq!(
            overridden_fav.rejection_reasons,
            vec![RejectionReason::TooShort]
        );
        assert_eq!(overridden_fav.decision, ClipDecision::Favorite);

        // User-overridden Rejected stays Rejected even when clip is good.
        let good_analysis = merge_and_score_analysis(
            sample_cache_key(),
            0.5,
            &[good_video_window(0.0, 0.5)],
            None,
        );
        let mut overridden_rej = make_clip(Some(sample_metadata(5.0)), Some(good_analysis.clone()));
        overridden_rej.decision = ClipDecision::Rejected;
        overridden_rej.user_overridden = true;
        evaluate_clip_decision(&mut overridden_rej, &rules);
        assert!(overridden_rej.rejection_reasons.is_empty());
        assert_eq!(overridden_rej.decision, ClipDecision::Rejected);

        // Non-overridden Rejected is restored to Keep when rules are satisfied.
        let mut auto_restored = make_clip(Some(sample_metadata(5.0)), Some(good_analysis.clone()));
        auto_restored.decision = ClipDecision::Rejected;
        auto_restored.user_overridden = false;
        evaluate_clip_decision(&mut auto_restored, &rules);
        assert!(auto_restored.rejection_reasons.is_empty());
        assert_eq!(auto_restored.decision, ClipDecision::Keep);

        // Non-overridden Favorite is preserved when rules are satisfied.
        let mut fav = make_clip(Some(sample_metadata(5.0)), Some(good_analysis));
        fav.decision = ClipDecision::Favorite;
        fav.user_overridden = false;
        evaluate_clip_decision(&mut fav, &rules);
        assert!(fav.rejection_reasons.is_empty());
        assert_eq!(fav.decision, ClipDecision::Favorite);
    }
}
