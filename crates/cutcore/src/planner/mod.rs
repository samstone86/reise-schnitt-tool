//! Deterministic cut-plan generation, frame-accurate snapping, and trim/normalization orchestration.
//!
//! This module coordinates clip filtering, deterministic ordering, trim-window selection
//! ([`trim`]), per-clip O-Ton loudness normalization ([`normalize`]), and exact rational
//! timeline offset accumulation ([`RationalTime`]).

pub mod normalize;
pub mod trim;

use std::cmp::Ordering;

use chrono::Utc;

use crate::camera_sync::effective_clip_timestamp_millis;
use crate::error::{CutError, Result};
use crate::models::{
    CameraOffset, Clip, ClipDecision, CutEntry, CutPlan, CutRules, ProjectFile, RationalTime,
    SortOrder, TimeRange, TimelineSettings,
};

pub use normalize::compute_clip_gain_db;
pub use trim::{best_window, effective_source_bounds, select_clip_trim, TrimSelection};

/// Default overall quality score assumed for clips without cached analysis.
const DEFAULT_UNANALYZED_SCORE: f32 = 0.5;

/// Small floating-point tolerance (in frames) used when converting boundary timestamps
/// to inclusive integer frame bounds so exact rational values are not shifted by rounding noise.
const BOUND_FRAME_EPSILON: f64 = 1e-9;

/// Small floating-point tolerance (in seconds) when checking `min_clip_duration_secs`.
const MIN_DURATION_EPSILON_SECS: f64 = 1e-6;

/// Generates a deterministic, frame-accurate [`CutPlan`] for the given [`ProjectFile`].
///
/// Delegates to [`generate_cut_plan_from_parts_with_offsets`] using the project's clips, rules,
/// timeline settings, and per-camera clock offsets.
pub fn generate_cut_plan(project: &ProjectFile) -> Result<CutPlan> {
    generate_cut_plan_from_parts_with_offsets(
        &project.clips,
        &project.rules,
        &project.timeline,
        &project.camera_offsets,
    )
}

/// Generates a deterministic, frame-accurate [`CutPlan`] from raw clip, rule, and timeline slices
/// without camera clock offsets.
///
/// Delegates to [`generate_cut_plan_from_parts_with_offsets`] with an empty offset slice.
pub fn generate_cut_plan_from_parts(
    clips: &[Clip],
    rules: &CutRules,
    timeline: &TimelineSettings,
) -> Result<CutPlan> {
    generate_cut_plan_from_parts_with_offsets(clips, rules, timeline, &[])
}

/// Generates a deterministic, frame-accurate [`CutPlan`] from raw clip, rule, timeline, and
/// camera-offset slices.
///
/// # Behavior
/// 1. Validates that `timeline.fps_num > 0` and `timeline.fps_den > 0`.
/// 2. Partitions clips: [`ClipDecision::Rejected`] clips and clips without valid
///    [`effective_source_bounds`] are placed into [`CutPlan::excluded_clip_ids`].
/// 3. Sorts remaining candidate clips deterministically according to `rules.sort_order`
///    (applying `camera_offsets` non-destructively to chronological timestamps), breaking ties
///    with a seeded FNV-1a hash of `(rules.seed, clip.id)` and then `clip.id`.
/// 4. Trims each clip via [`select_clip_trim`], snaps In/Out points to exact timeline frames
///    clamped within the clip's source bounds, rejects clips whose snapped duration falls below
///    `rules.min_clip_duration_secs`, computes optional O-Ton gain via [`compute_clip_gain_db`],
///    and accumulates exact [`RationalTime`] timeline offsets with zero cumulative drift.
pub fn generate_cut_plan_from_parts_with_offsets(
    clips: &[Clip],
    rules: &CutRules,
    timeline: &TimelineSettings,
    camera_offsets: &[CameraOffset],
) -> Result<CutPlan> {
    if timeline.fps_num == 0 || timeline.fps_den == 0 {
        return Err(CutError::InvalidTime(format!(
            "Invalid timeline frame rate {}/{}: numerator and denominator must be positive",
            timeline.fps_num, timeline.fps_den
        )));
    }

    let mut excluded_clip_ids: Vec<String> = Vec::new();
    let mut candidates: Vec<(&Clip, TimeRange)> = Vec::with_capacity(clips.len());

    for clip in clips {
        if clip.decision == ClipDecision::Rejected {
            excluded_clip_ids.push(clip.id.clone());
            continue;
        }

        match effective_source_bounds(clip) {
            Some(bounds) => candidates.push((clip, bounds)),
            None => excluded_clip_ids.push(clip.id.clone()),
        }
    }

    candidates.sort_by(|(a, _), (b, _)| {
        compare_clips(a, b, rules.sort_order, rules.seed, camera_offsets)
    });

    let mut entries: Vec<CutEntry> = Vec::with_capacity(candidates.len());
    let mut running_offset = RationalTime::zero();

    for (clip, bounds) in candidates {
        let Some(selection) = select_clip_trim(clip, rules) else {
            excluded_clip_ids.push(clip.id.clone());
            continue;
        };

        let min_bound_exact =
            seconds_to_exact_frames(bounds.start_secs, timeline.fps_num, timeline.fps_den)?;
        let max_bound_exact =
            seconds_to_exact_frames(bounds.end_secs, timeline.fps_num, timeline.fps_den)?;

        let min_bound_frames = (min_bound_exact - BOUND_FRAME_EPSILON).ceil().max(0.0) as i64;
        let max_bound_frames = (max_bound_exact + BOUND_FRAME_EPSILON).floor().max(0.0) as i64;

        if max_bound_frames <= min_bound_frames {
            excluded_clip_ids.push(clip.id.clone());
            continue;
        }

        let snapped_in_exact =
            seconds_to_exact_frames(selection.start_secs, timeline.fps_num, timeline.fps_den)?;
        let snapped_out_exact =
            seconds_to_exact_frames(selection.end_secs, timeline.fps_num, timeline.fps_den)?;

        let in_frames = (snapped_in_exact.round() as i64)
            .max(min_bound_frames)
            .min(max_bound_frames);
        let out_frames = (snapped_out_exact.round() as i64)
            .max(min_bound_frames)
            .min(max_bound_frames);

        if out_frames <= in_frames {
            excluded_clip_ids.push(clip.id.clone());
            continue;
        }

        let in_point = RationalTime::from_frames(in_frames, timeline.fps_num, timeline.fps_den)?;
        let out_point = RationalTime::from_frames(out_frames, timeline.fps_num, timeline.fps_den)?;
        let duration = out_point.sub(in_point)?;

        if duration.num <= 0
            || duration.to_seconds() + MIN_DURATION_EPSILON_SECS < rules.min_clip_duration_secs
        {
            excluded_clip_ids.push(clip.id.clone());
            continue;
        }

        let selected_range = TimeRange {
            start_secs: in_point.to_seconds(),
            end_secs: out_point.to_seconds(),
        };
        let gain_db = compute_clip_gain_db(clip, selected_range, &rules.audio_normalization);

        let timeline_offset = running_offset;
        running_offset = running_offset.add(duration)?;

        entries.push(CutEntry {
            clip_id: clip.id.clone(),
            source_path: clip.source_path.clone(),
            in_point,
            duration,
            timeline_offset,
            gain_db,
            speech_protected: selection.speech_protected,
            end_click_trimmed: selection.end_click_trimmed,
            locked: false,
            j_cut_frames: None,
            l_cut_frames: None,
            audio_fade_in_frames: 0,
            audio_fade_out_frames: 0,
            skip_or_move_reason: None,
        });
    }

    Ok(CutPlan {
        created_at: Utc::now(),
        seed: rules.seed,
        timeline: timeline.clone(),
        total_duration: running_offset,
        entries,
        excluded_clip_ids,
    })
}

/// Converts a finite seconds value to an exact floating-point frame count at `fps_num / fps_den`,
/// verifying that the result fits within `i64` bounds.
fn seconds_to_exact_frames(secs: f64, fps_num: u32, fps_den: u32) -> Result<f64> {
    if !secs.is_finite() {
        return Err(CutError::InvalidTime(format!(
            "Cannot snap non-finite seconds value: {secs}"
        )));
    }

    let exact_frames = secs * f64::from(fps_num) / f64::from(fps_den);
    if !exact_frames.is_finite()
        || exact_frames < (i64::MIN as f64)
        || exact_frames > (i64::MAX as f64)
    {
        return Err(CutError::InvalidTime(format!(
            "Seconds value {secs} overflows frame count at {fps_num}/{fps_den} fps"
        )));
    }

    Ok(exact_frames)
}

/// Compares two candidate clips deterministically according to `sort_order`, `seed`, and
/// non-destructive `camera_offsets`.
fn compare_clips(
    a: &Clip,
    b: &Clip,
    sort_order: SortOrder,
    seed: u64,
    camera_offsets: &[CameraOffset],
) -> Ordering {
    match sort_order {
        SortOrder::Chronological => clip_timestamp_millis(a, camera_offsets)
            .cmp(&clip_timestamp_millis(b, camera_offsets))
            .then_with(|| compare_tie_break(a, b, seed)),
        SortOrder::TimelineOrder => {
            let a_key = match a.timeline_index {
                Some(idx) => (0_u8, idx),
                None => (1_u8, usize::MAX),
            };
            let b_key = match b.timeline_index {
                Some(idx) => (0_u8, idx),
                None => (1_u8, usize::MAX),
            };
            a_key
                .cmp(&b_key)
                .then_with(|| {
                    clip_timestamp_millis(a, camera_offsets)
                        .cmp(&clip_timestamp_millis(b, camera_offsets))
                })
                .then_with(|| compare_tie_break(a, b, seed))
        }
        SortOrder::Score => clip_quality_score(b)
            .total_cmp(&clip_quality_score(a))
            .then_with(|| decision_rank(a.decision).cmp(&decision_rank(b.decision)))
            .then_with(|| {
                clip_timestamp_millis(a, camera_offsets)
                    .cmp(&clip_timestamp_millis(b, camera_offsets))
            })
            .then_with(|| compare_tie_break(a, b, seed)),
    }
}

/// Deterministic tie-breaker using a seeded 64-bit FNV-1a hash of `(seed, clip.id)`,
/// falling back to lexicographical `clip.id` comparison if hashes collide.
fn compare_tie_break(a: &Clip, b: &Clip, seed: u64) -> Ordering {
    fnv1a_seeded_hash(seed, &a.id)
        .cmp(&fnv1a_seeded_hash(seed, &b.id))
        .then_with(|| a.id.cmp(&b.id))
}

/// Computes a deterministic 64-bit FNV-1a hash of `(seed, clip_id)`.
fn fnv1a_seeded_hash(seed: u64, clip_id: &str) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = FNV_OFFSET_BASIS;
    for byte in seed.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    for byte in clip_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Returns the clip's effective chronological timestamp in UTC milliseconds.
///
/// Uses [`effective_clip_timestamp_millis`] when `metadata.creation_time` is present,
/// otherwise falls back to `modified_unix_secs.saturating_mul(1000)`.
fn clip_timestamp_millis(clip: &Clip, camera_offsets: &[CameraOffset]) -> i64 {
    effective_clip_timestamp_millis(clip, camera_offsets)
        .unwrap_or_else(|| clip.modified_unix_secs.saturating_mul(1_000))
}

/// Returns the clip's finite overall quality score, defaulting to `0.5` when unanalyzed.
fn clip_quality_score(clip: &Clip) -> f32 {
    clip.analysis
        .as_ref()
        .map(|analysis| analysis.overall_score)
        .filter(|score| score.is_finite())
        .unwrap_or(DEFAULT_UNANALYZED_SCORE)
}

/// Maps a [`ClipDecision`] to a sort priority (`Favorite` before `Keep`).
fn decision_rank(decision: ClipDecision) -> u8 {
    match decision {
        ClipDecision::Favorite => 0,
        ClipDecision::Keep => 1,
        ClipDecision::Rejected => 2,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::{DateTime, TimeZone, Utc};

    use super::*;
    use crate::fcpxml::export_fcpxml;
    use crate::models::{
        AnalysisCacheKey, ClipAnalysis, MediaMetadata, Orientation, TimeWindowMetrics, TrimMode,
    };

    fn utc_secs(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0)
            .single()
            .expect("valid UTC timestamp")
    }

    fn make_clean_windows(duration_secs: f64, audio_rms_db: Option<f32>) -> Vec<TimeWindowMetrics> {
        let count = (duration_secs * 2.0).ceil() as usize;
        (0..count)
            .map(|idx| {
                let start = (idx as f64) * 0.5;
                let end = ((idx + 1) as f64 * 0.5).min(duration_secs);
                TimeWindowMetrics {
                    start_secs: start,
                    end_secs: end,
                    sharpness: 0.85,
                    mean_luma: 0.5,
                    clipped_black_ratio: 0.0,
                    clipped_white_ratio: 0.0,
                    shake_score: 0.05,
                    motion_amount: 0.2,
                    is_black: false,
                    is_freeze: false,
                    scene_change: false,
                    audio_rms_db,
                    speech_activity: false,
                    end_click_detected: false,
                    quality_score: 0.85,
                }
            })
            .collect()
    }

    fn make_clip(
        id: &str,
        duration_secs: f64,
        modified_unix_secs: i64,
        creation_time: Option<DateTime<Utc>>,
    ) -> Clip {
        let source_path = PathBuf::from(format!("C:/footage/{id}.mp4"));
        let cache_key = AnalysisCacheKey {
            source_path: source_path.clone(),
            file_size: 1024,
            modified_unix_secs,
        };
        Clip {
            id: id.to_string(),
            source_path,
            file_size: 1024,
            modified_unix_secs,
            metadata: Some(MediaMetadata {
                duration_secs,
                fps_num: 25,
                fps_den: 1,
                width: 3840,
                height: 2160,
                rotation: 0,
                orientation: Orientation::Landscape,
                codec: "h264".to_string(),
                bit_depth: Some(8),
                is_hdr: false,
                has_audio: true,
                audio_sample_rate: Some(48_000),
                audio_channels: Some(2),
                creation_time,
                camera_model: None,
                gps: None,
                timecode: None,
                timecode_fps_num: None,
                timecode_fps_den: None,
                probe_version: 0,
            }),
            thumbnails: Vec::new(),
            analysis: Some(ClipAnalysis {
                cache_key,
                window_secs: 0.5,
                windows: make_clean_windows(duration_secs, Some(-24.0)),
                overall_score: 0.8,
                mean_audio_rms_db: Some(-24.0),
            }),
            decision: ClipDecision::Keep,
            user_overridden: false,
            rejection_reasons: Vec::new(),
            timeline_index: None,
            source_bounds: None,
            probe_error: None,
        }
    }

    #[test]
    fn chronological_sort_uses_creation_time_and_modified_fallback() {
        let clip_late_creation = make_clip("c_late", 5.0, 100, Some(utc_secs(3_000)));
        let clip_mid_fallback = make_clip("c_mid", 5.0, 2_000, None);
        let clip_early_creation = make_clip("c_early", 5.0, 9_000, Some(utc_secs(1_000)));

        let rules = CutRules {
            sort_order: SortOrder::Chronological,
            ..Default::default()
        };

        let plan = generate_cut_plan_from_parts(
            &[clip_late_creation, clip_mid_fallback, clip_early_creation],
            &rules,
            &TimelineSettings::default(),
        )
        .expect("cut plan");

        let ids: Vec<&str> = plan.entries.iter().map(|e| e.clip_id.as_str()).collect();
        assert_eq!(ids, vec!["c_early", "c_mid", "c_late"]);
    }

    #[test]
    fn timeline_order_sort_preserves_timeline_index_before_unindexed_clips() {
        let mut c0 = make_clip("c0", 5.0, 3_000, Some(utc_secs(3_000)));
        c0.timeline_index = Some(0);

        let mut c1 = make_clip("c1", 5.0, 1_000, Some(utc_secs(1_000)));
        c1.timeline_index = Some(2);

        let mut c2 = make_clip("c2", 5.0, 2_000, Some(utc_secs(2_000)));
        c2.timeline_index = Some(1);

        let c_unindexed_early = make_clip("c_u1", 5.0, 500, Some(utc_secs(500)));
        let c_unindexed_late = make_clip("c_u2", 5.0, 900, Some(utc_secs(900)));

        let rules = CutRules {
            sort_order: SortOrder::TimelineOrder,
            ..Default::default()
        };

        let plan = generate_cut_plan_from_parts(
            &[c_unindexed_late, c1, c2, c0, c_unindexed_early],
            &rules,
            &TimelineSettings::default(),
        )
        .expect("cut plan");

        let ids: Vec<&str> = plan.entries.iter().map(|e| e.clip_id.as_str()).collect();
        assert_eq!(ids, vec!["c0", "c2", "c1", "c_u1", "c_u2"]);
    }

    #[test]
    fn score_sort_orders_descending_and_prefers_favorite_on_tie() {
        let mut low = make_clip("low", 5.0, 1_000, Some(utc_secs(1_000)));
        if let Some(a) = low.analysis.as_mut() {
            a.overall_score = 0.4;
        }

        let mut keep_tie = make_clip("keep_tie", 5.0, 1_000, Some(utc_secs(1_000)));
        if let Some(a) = keep_tie.analysis.as_mut() {
            a.overall_score = 0.75;
        }
        keep_tie.decision = ClipDecision::Keep;

        let mut fav_tie = make_clip("fav_tie", 5.0, 2_000, Some(utc_secs(2_000)));
        if let Some(a) = fav_tie.analysis.as_mut() {
            a.overall_score = 0.75;
        }
        fav_tie.decision = ClipDecision::Favorite;

        let mut unanalyzed = make_clip("unanalyzed", 5.0, 1_000, Some(utc_secs(1_000)));
        unanalyzed.analysis = None; // defaults to 0.5

        let mut top = make_clip("top", 5.0, 3_000, Some(utc_secs(3_000)));
        if let Some(a) = top.analysis.as_mut() {
            a.overall_score = 0.95;
        }

        let rules = CutRules {
            sort_order: SortOrder::Score,
            ..Default::default()
        };

        let plan = generate_cut_plan_from_parts(
            &[low, keep_tie, unanalyzed, fav_tie, top],
            &rules,
            &TimelineSettings::default(),
        )
        .expect("cut plan");

        let ids: Vec<&str> = plan.entries.iter().map(|e| e.clip_id.as_str()).collect();
        assert_eq!(ids, vec!["top", "fav_tie", "keep_tie", "unanalyzed", "low"]);
    }

    #[test]
    fn excludes_rejected_unbounded_and_too_short_clips() {
        let valid = make_clip("valid", 5.0, 1_000, Some(utc_secs(1_000)));

        let mut rejected = make_clip("rejected", 5.0, 1_001, Some(utc_secs(1_001)));
        rejected.decision = ClipDecision::Rejected;

        let mut no_bounds = make_clip("no_bounds", 5.0, 1_002, Some(utc_secs(1_002)));
        no_bounds.metadata = None;
        no_bounds.source_bounds = None;

        let too_short = make_clip("too_short", 1.2, 1_003, Some(utc_secs(1_003)));

        let rules = CutRules {
            min_clip_duration_secs: 2.0,
            ..Default::default()
        };

        let plan = generate_cut_plan_from_parts(
            &[valid, rejected, no_bounds, too_short],
            &rules,
            &TimelineSettings::default(),
        )
        .expect("cut plan");

        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.entries[0].clip_id, "valid");
        assert!(plan.excluded_clip_ids.contains(&"rejected".to_string()));
        assert!(plan.excluded_clip_ids.contains(&"no_bounds".to_string()));
        assert!(plan.excluded_clip_ids.contains(&"too_short".to_string()));
        assert_eq!(plan.excluded_clip_ids.len(), 3);
    }

    #[test]
    fn frame_accurate_snapping_zero_drift_pal_and_ntsc() {
        // 25 fps PAL: 10 clips of 3.04s (76 frames each = 76/25s) -> exact 760/25s = 152/5s
        let pal_clips: Vec<Clip> = (0..10)
            .map(|i| {
                let mut c = make_clip(&format!("pal_{i:02}"), 3.04, 1_000 + i as i64, None);
                c.analysis = None;
                c
            })
            .collect();

        let pal_timeline = TimelineSettings {
            fps_num: 25,
            fps_den: 1,
            ..TimelineSettings::default()
        };
        let rules = CutRules {
            trim_mode: TrimMode::CleanEdges,
            min_clip_duration_secs: 1.0,
            ..Default::default()
        };

        let pal_plan =
            generate_cut_plan_from_parts(&pal_clips, &rules, &pal_timeline).expect("PAL plan");
        assert_eq!(pal_plan.entries.len(), 10);

        let expected_pal_clip = RationalTime::from_frames(76, 25, 1).expect("76 frames");
        for (idx, entry) in pal_plan.entries.iter().enumerate() {
            assert_eq!(entry.duration, expected_pal_clip);
            let expected_offset =
                RationalTime::from_frames((idx as i64) * 76, 25, 1).expect("offset");
            assert_eq!(entry.timeline_offset, expected_offset);
        }
        assert_eq!(
            pal_plan.total_duration,
            RationalTime::from_frames(760, 25, 1).expect("total PAL")
        );

        // 29.97 fps NTSC (30000/1001): 20 clips of exact 90 frames (90 * 1001 / 30000 = 3.003s)
        let ntsc_clip_secs = 90.0 * 1001.0 / 30_000.0;
        let ntsc_clips: Vec<Clip> = (0..20)
            .map(|i| {
                let mut c = make_clip(
                    &format!("ntsc_{i:02}"),
                    ntsc_clip_secs,
                    2_000 + i as i64,
                    None,
                );
                c.analysis = None;
                c
            })
            .collect();

        let ntsc_timeline = TimelineSettings {
            fps_num: 30_000,
            fps_den: 1001,
            ..TimelineSettings::default()
        };
        let ntsc_plan =
            generate_cut_plan_from_parts(&ntsc_clips, &rules, &ntsc_timeline).expect("NTSC plan");
        assert_eq!(ntsc_plan.entries.len(), 20);

        let expected_ntsc_clip = RationalTime::from_frames(90, 30_000, 1001).expect("90 frames");
        for (idx, entry) in ntsc_plan.entries.iter().enumerate() {
            assert_eq!(entry.duration, expected_ntsc_clip);
            let expected_offset =
                RationalTime::from_frames((idx as i64) * 90, 30_000, 1001).expect("ntsc offset");
            assert_eq!(entry.timeline_offset, expected_offset);
        }
        assert_eq!(
            ntsc_plan.total_duration,
            RationalTime::from_frames(1_800, 30_000, 1001).expect("total NTSC")
        );
    }

    #[test]
    fn deterministic_reproducibility_with_same_seed() {
        // All clips share identical timestamps so ordering depends solely on the seeded tie-breaker.
        let clips: Vec<Clip> = ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"]
            .iter()
            .map(|id| make_clip(id, 4.0, 1_700_000_000, Some(utc_secs(1_700_000_000))))
            .collect();

        let rules = CutRules {
            seed: 123_456_789,
            ..Default::default()
        };
        let timeline = TimelineSettings::default();

        let plan_a = generate_cut_plan_from_parts(&clips, &rules, &timeline).expect("plan a");
        let plan_b = generate_cut_plan_from_parts(&clips, &rules, &timeline).expect("plan b");

        assert_eq!(plan_a.entries, plan_b.entries);
        assert_eq!(plan_a.total_duration, plan_b.total_duration);
        assert_eq!(plan_a.excluded_clip_ids, plan_b.excluded_clip_ids);
        assert_eq!(plan_a.seed, plan_b.seed);
    }

    #[test]
    fn invalid_timeline_fps_returns_invalid_time_error() {
        let clip = make_clip("c1", 5.0, 1_000, None);
        let rules = CutRules::default();

        let zero_num = TimelineSettings {
            fps_num: 0,
            fps_den: 1,
            ..TimelineSettings::default()
        };
        assert!(matches!(
            generate_cut_plan_from_parts(std::slice::from_ref(&clip), &rules, &zero_num),
            Err(CutError::InvalidTime(_))
        ));

        let zero_den = TimelineSettings {
            fps_num: 25,
            fps_den: 0,
            ..TimelineSettings::default()
        };
        assert!(matches!(
            generate_cut_plan_from_parts(&[clip], &rules, &zero_den),
            Err(CutError::InvalidTime(_))
        ));
    }

    #[test]
    fn end_to_end_generate_cut_plan_and_export_fcpxml() {
        let mut project = ProjectFile::new("Alpen Trip", PathBuf::from("C:/projects/alpen"));
        project.timeline = TimelineSettings {
            fps_num: 25,
            fps_den: 1,
            width: 3840,
            height: 2160,
            fcpxml_version: "1.9".to_string(),
        };
        project.rules.sort_order = SortOrder::Chronological;
        project.rules.min_clip_duration_secs = 2.0;

        let clip_a = make_clip("clip_a", 6.0, 1_000, Some(utc_secs(1_000)));
        let clip_b = make_clip("clip_b", 4.0, 2_000, Some(utc_secs(2_000)));
        let mut clip_rejected = make_clip("clip_rej", 5.0, 1_500, Some(utc_secs(1_500)));
        clip_rejected.decision = ClipDecision::Rejected;

        project.clips = vec![clip_b, clip_rejected, clip_a];

        let plan = generate_cut_plan(&project).expect("generate cut plan");
        assert_eq!(plan.entries.len(), 2);
        assert_eq!(plan.entries[0].clip_id, "clip_a");
        assert_eq!(plan.entries[1].clip_id, "clip_b");
        assert_eq!(plan.excluded_clip_ids, vec!["clip_rej".to_string()]);

        let xml = export_fcpxml(&project.name, &project.timeline, &plan, &project.clips)
            .expect("export fcpxml");
        assert!(xml.contains("<fcpxml version=\"1.9\">"));
        assert!(xml.contains("name=\"clip_a\""));
        assert!(xml.contains("name=\"clip_b\""));
        assert!(!xml.contains("clip_rej"));
        assert!(xml.contains(&format!(
            "duration=\"{}\"",
            plan.total_duration.to_fcpxml_string()
        )));
    }

    #[test]
    fn chronological_sort_applies_camera_offsets_without_mutating_creation_time() {
        // Phone recorded at 12:00 and 12:10; Drone recorded in UTC at 10:05 (actually 12:05).
        let phone_1_time = utc_secs(1_700_000_000);
        let phone_2_time = utc_secs(1_700_000_600);
        let drone_raw_time = utc_secs(1_700_000_000 - 7_200 + 300);

        let mut phone_1 = make_clip("phone_1", 5.0, 100, Some(phone_1_time));
        if let Some(meta) = phone_1.metadata.as_mut() {
            meta.camera_model = Some("iPhone 15".to_string());
        }

        let mut phone_2 = make_clip("phone_2", 5.0, 200, Some(phone_2_time));
        if let Some(meta) = phone_2.metadata.as_mut() {
            meta.camera_model = Some("iPhone 15".to_string());
        }

        let mut drone_mid = make_clip("drone_mid", 5.0, 300, Some(drone_raw_time));
        if let Some(meta) = drone_mid.metadata.as_mut() {
            meta.camera_model = Some("DJI Mini 4 Pro".to_string());
        }

        let mut project = ProjectFile::new("MultiCam", PathBuf::from("C:/projects/multicam"));
        project.rules.sort_order = SortOrder::Chronological;
        project.clips = vec![phone_2, drone_mid, phone_1];

        // Without offsets, drone_mid sorts first due to its 2-hour-earlier UTC timestamp.
        let plan_unshifted = generate_cut_plan(&project).expect("unshifted plan");
        let ids_unshifted: Vec<&str> = plan_unshifted
            .entries
            .iter()
            .map(|e| e.clip_id.as_str())
            .collect();
        assert_eq!(ids_unshifted, vec!["drone_mid", "phone_1", "phone_2"]);

        // With +7200s offset on DJI Mini 4 Pro, drone_mid slots between phone_1 and phone_2.
        project.camera_offsets = vec![CameraOffset {
            camera_key: "DJI Mini 4 Pro".to_string(),
            offset_secs: 7_200,
        }];
        let plan_shifted = generate_cut_plan(&project).expect("shifted plan");
        let ids_shifted: Vec<&str> = plan_shifted
            .entries
            .iter()
            .map(|e| e.clip_id.as_str())
            .collect();
        assert_eq!(ids_shifted, vec!["phone_1", "drone_mid", "phone_2"]);

        // Verify original creation_time on drone_mid was not mutated.
        let drone_after = project
            .clips
            .iter()
            .find(|c| c.id == "drone_mid")
            .expect("drone clip present");
        assert_eq!(
            drone_after.metadata.as_ref().and_then(|m| m.creation_time),
            Some(drone_raw_time)
        );
    }
}
