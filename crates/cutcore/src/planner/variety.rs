//! Visual variety scoring, burst thinning, and day/location-clustered ordering
//! for deterministic V2 chronological cut planning.

use std::cmp::Ordering;

use crate::analysis::similarity::visual_similarity;
use crate::camera_sync::{effective_clip_timestamp_millis, normalize_camera_key};
use crate::models::{
    CameraOffset, Clip, ClipDecision, CutRules, GpsCoords, SortOrder, VisualSignature,
};

/// Earth mean radius in meters for Haversine GPS distance calculations.
const EARTH_RADIUS_METERS: f64 = 6_371_000.0;

/// Milliseconds in one UTC calendar day.
const MILLIS_PER_DAY: i64 = 86_400_000;

/// Minimum time gap (45 minutes) that starts a new day/location cluster.
const CLUSTER_TIME_GAP_MILLIS: i64 = 45 * 60 * 1_000;

/// Minimum GPS distance in meters that marks a location change.
const LOCATION_DISTANCE_THRESHOLD_METERS: f64 = 250.0;

/// Default overall quality score when a clip has no finite analysis score.
const DEFAULT_SCORE: f32 = 0.5;

/// Default mean motion level when a clip has no analysis windows.
const DEFAULT_MOTION: f32 = 0.5;

/// Minimum visual similarity required to group consecutive shots into a burst.
const BURST_SIMILARITY_THRESHOLD: f32 = 0.85;

/// Visual similarity above which a soft penalty is applied in greedy selection.
const SOFT_SIMILARITY_THRESHOLD: f32 = 0.70;

/// Visual similarity above which a non-favorite candidate may be skipped as redundant.
const REDUNDANT_SIMILARITY_THRESHOLD: f32 = 0.92;

/// High visual similarity threshold for skipping a trailing redundant non-favorite clip.
const HIGH_REDUNDANT_SIMILARITY_THRESHOLD: f32 = 0.95;

/// Motion threshold below which a clip is classified as static.
const STATIC_MOTION_THRESHOLD: f32 = 0.25;

/// Motion threshold above which a clip is classified as kinetic.
const KINETIC_MOTION_THRESHOLD: f32 = 0.65;

/// German explanation recorded when a burst duplicate is thinned out.
pub const REASON_BURST_THINNED: &str =
    "Serienaufnahme ausgedünnt (ähnlicher besserer Clip gewählt)";

/// German explanation recorded when a wide/drone shot opens a new location cluster.
pub const REASON_WIDE_OPENER: &str = "Drohne/Weitwinkel als Orts-Einstieg vorgezogen";

/// German explanation recorded when a visually near-identical clip is skipped.
pub const REASON_SIMILAR_SKIPPED: &str = "Übersprungen: visuell sehr ähnlich zum Vorgänger";

/// German explanation recorded when a clip is reordered for camera/perspective variety.
pub const REASON_CAMERA_SWITCH: &str = "Umgestellt: Kamera-/Perspektivwechsel";

/// German explanation recorded when a clip is reordered for static/kinetic motion contrast.
pub const REASON_MOTION_CONTRAST: &str = "Umgestellt: Wechsel von Ruhe und Bewegung";

/// German explanation recorded when a clip is reordered to avoid visual similarity.
pub const REASON_VISUAL_VARIETY: &str = "Umgestellt: Visuelle Abwechslung";

/// Case-insensitive camera model and filename markers identifying drone or wide-angle shots.
const WIDE_OR_DRONE_MARKERS: &[&str] = &[
    "dji",
    "mavic",
    "mini",
    "air ",
    "air2",
    "air3",
    "avata",
    "phantom",
    "inspire",
    "skydio",
    "autel",
    "gopro",
    "hero",
    "osmo",
    "action",
    "insta360",
    "wide",
];

/// A single selected clip from the input candidate slice with an optional German reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarietyChoice {
    /// Index into the chronologically-sorted candidate slice.
    pub clip_index: usize,
    /// Short German explanation if the clip was promoted or reordered for variety.
    pub reason: Option<String>,
}

/// Result of variety-aware thinning and within-cluster ordering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarietyPlanOrder {
    /// Ordered kept candidate clips.
    pub ordered: Vec<VarietyChoice>,
    /// Pairs of `(clip_id, german_reason)` for clips thinned or skipped by variety rules.
    pub skipped: Vec<(String, String)>,
}

/// Coarse motion class used for static/kinetic alternation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotionClass {
    Static,
    Moderate,
    Kinetic,
}

/// Precomputed per-clip features for fast O(k^2) within-cluster greedy selection.
struct ClipFeatures<'a> {
    clip_index: usize,
    clip_id: &'a str,
    cluster_pos: usize,
    overall_score: f32,
    is_favorite: bool,
    is_wide_or_drone: bool,
    camera_key: String,
    gps: Option<GpsCoords>,
    mean_motion: f32,
    motion_class: MotionClass,
    visual_signature: Option<&'a VisualSignature>,
    tie_hash: u64,
}

/// Computes the great-circle Haversine distance in meters between two GPS coordinates.
///
/// Returns `0.0` if any latitude or longitude component is non-finite.
pub fn haversine_distance_meters(a: GpsCoords, b: GpsCoords) -> f64 {
    if !a.latitude.is_finite()
        || !a.longitude.is_finite()
        || !b.latitude.is_finite()
        || !b.longitude.is_finite()
    {
        return 0.0;
    }

    let lat1 = a.latitude.to_radians();
    let lat2 = b.latitude.to_radians();
    let dlat = (b.latitude - a.latitude).to_radians();
    let dlon = (b.longitude - a.longitude).to_radians();

    let sin_dlat = (dlat * 0.5).sin();
    let sin_dlon = (dlon * 0.5).sin();
    let h = sin_dlat * sin_dlat + lat1.cos() * lat2.cos() * sin_dlon * sin_dlon;
    let c = 2.0 * h.clamp(0.0, 1.0).sqrt().asin();
    EARTH_RADIUS_METERS * c
}

/// Returns `true` if `clip` appears to be recorded on a drone or wide-angle action camera
/// based on case-insensitive matching against `camera_model` and the source filename.
pub fn is_wide_or_drone_shot(clip: &Clip) -> bool {
    if let Some(model) = clip
        .metadata
        .as_ref()
        .and_then(|meta| meta.camera_model.as_deref())
    {
        let lower = model.to_lowercase();
        if WIDE_OR_DRONE_MARKERS.iter().any(|m| lower.contains(m)) {
            return true;
        }
    }

    if let Some(name) = clip.source_path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_lowercase();
        if WIDE_OR_DRONE_MARKERS.iter().any(|m| lower.contains(m)) {
            return true;
        }
    }

    false
}

/// Computes the mean `motion_amount` across a clip's analysis windows, defaulting to `0.5`
/// when the clip is unanalyzed or contains no finite motion values.
pub fn clip_mean_motion(clip: &Clip) -> f32 {
    let Some(analysis) = clip.analysis.as_ref() else {
        return DEFAULT_MOTION;
    };

    let mut sum = 0.0f64;
    let mut count = 0usize;
    for win in &analysis.windows {
        if win.motion_amount.is_finite() {
            sum += f64::from(win.motion_amount);
            count += 1;
        }
    }

    if count == 0 {
        DEFAULT_MOTION
    } else {
        ((sum / count as f64) as f32).clamp(0.0, 1.0)
    }
}

/// Groups chronologically-sorted clips into day/location clusters.
///
/// A new cluster starts whenever:
/// - the UTC calendar day of the effective timestamp changes, OR
/// - the time gap from the previous clip is `>= 45` minutes, OR
/// - both the previous and current clips have GPS coordinates more than `250 m` apart.
pub fn cluster_chronological_clips(
    clips: &[&Clip],
    camera_offsets: &[CameraOffset],
) -> Vec<Vec<usize>> {
    if clips.is_empty() {
        return Vec::new();
    }

    let mut clusters: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = vec![0];
    let mut prev_ts = effective_timestamp_millis(clips[0], camera_offsets);
    let mut prev_day = utc_day_index(prev_ts);
    let mut prev_gps = clip_gps(clips[0]);

    for (idx, clip) in clips.iter().enumerate().skip(1) {
        let cur_ts = effective_timestamp_millis(clip, camera_offsets);
        let cur_day = utc_day_index(cur_ts);
        let cur_gps = clip_gps(clip);

        let day_changed = cur_day != prev_day;
        let gap_exceeded = cur_ts.saturating_sub(prev_ts) >= CLUSTER_TIME_GAP_MILLIS;
        let location_changed = match (prev_gps, cur_gps) {
            (Some(a), Some(b)) => {
                haversine_distance_meters(a, b) > LOCATION_DISTANCE_THRESHOLD_METERS
            }
            _ => false,
        };

        if day_changed || gap_exceeded || location_changed {
            clusters.push(current);
            current = vec![idx];
        } else {
            current.push(idx);
        }

        prev_ts = cur_ts;
        prev_day = cur_day;
        prev_gps = cur_gps;
    }

    clusters.push(current);
    clusters
}

/// Applies deterministic burst thinning and within-cluster variety ordering to a slice of
/// candidate clips.
///
/// Only applies variety rules when `rules.sort_order == SortOrder::Chronological` and at least
/// one variety rule is active. For `SortOrder::TimelineOrder` and `SortOrder::Score`, returns
/// the identity order untouched.
pub fn order_and_thin_candidates(
    clips: &[&Clip],
    rules: &CutRules,
    camera_offsets: &[CameraOffset],
) -> VarietyPlanOrder {
    if clips.is_empty() {
        return VarietyPlanOrder {
            ordered: Vec::new(),
            skipped: Vec::new(),
        };
    }

    let variety = &rules.variety;
    let variety_disabled = variety.similarity_weight <= 0.0
        && variety.motion_alternation_weight <= 0.0
        && variety.max_consecutive_same_camera_location == 0
        && !variety.prefer_wide_on_location_change
        && variety.burst_window_secs <= 0.0;

    if rules.sort_order != SortOrder::Chronological || variety_disabled {
        return identity_order(clips.len());
    }

    let clusters = cluster_chronological_clips(clips, camera_offsets);
    let mut ordered: Vec<VarietyChoice> = Vec::with_capacity(clips.len());
    let mut skipped: Vec<(String, String)> = Vec::new();

    for (cluster_idx, cluster) in clusters.iter().enumerate() {
        let kept_after_burst = thin_cluster_bursts(
            clips,
            cluster,
            rules,
            camera_offsets,
            &mut skipped,
        );

        if kept_after_burst.is_empty() {
            continue;
        }

        if kept_after_burst.len() == 1 {
            ordered.push(VarietyChoice {
                clip_index: kept_after_burst[0],
                reason: None,
            });
            continue;
        }

        order_cluster_greedy(
            clips,
            &kept_after_burst,
            cluster_idx,
            rules,
            &mut ordered,
            &mut skipped,
        );
    }

    VarietyPlanOrder { ordered, skipped }
}

/// Returns identity chronological ordering with no skips or annotations.
fn identity_order(len: usize) -> VarietyPlanOrder {
    let ordered = (0..len)
        .map(|clip_index| VarietyChoice {
            clip_index,
            reason: None,
        })
        .collect();
    VarietyPlanOrder {
        ordered,
        skipped: Vec::new(),
    }
}

/// Rule 1: Thins visually near-identical consecutive burst clips within a cluster.
///
/// Requires `VisualSignature` on both clips so unanalyzed/V1 clips without signatures are
/// never dropped. Never drops [`ClipDecision::Favorite`] clips.
fn thin_cluster_bursts(
    clips: &[&Clip],
    cluster: &[usize],
    rules: &CutRules,
    camera_offsets: &[CameraOffset],
    skipped: &mut Vec<(String, String)>,
) -> Vec<usize> {
    let variety = &rules.variety;
    if variety.burst_window_secs <= 0.0 || variety.similarity_weight <= 0.0 || cluster.len() < 2 {
        return cluster.to_vec();
    }

    let burst_window_ms = (variety.burst_window_secs * 1_000.0).round() as i64;
    let mut kept: Vec<usize> = Vec::with_capacity(cluster.len());
    let mut run_start = 0usize;

    while run_start < cluster.len() {
        let mut run_end = run_start + 1;
        while run_end < cluster.len() {
            let prev_clip = clips[cluster[run_end - 1]];
            let cur_clip = clips[cluster[run_end]];
            if is_burst_pair(prev_clip, cur_clip, burst_window_ms, camera_offsets) {
                run_end += 1;
            } else {
                break;
            }
        }

        let run = &cluster[run_start..run_end];
        if run.len() == 1 {
            kept.push(run[0]);
        } else {
            let has_favorite = run
                .iter()
                .any(|&idx| clips[idx].decision == ClipDecision::Favorite);

            if has_favorite {
                for &idx in run {
                    if clips[idx].decision == ClipDecision::Favorite {
                        kept.push(idx);
                    } else {
                        let reason = REASON_BURST_THINNED.to_string();
                        skipped.push((clips[idx].id.clone(), reason));
                    }
                }
            } else {
                let mut best_idx = run[0];
                for &idx in &run[1..] {
                    if compare_burst_winner(clips[idx], clips[best_idx]) == Ordering::Greater {
                        best_idx = idx;
                    }
                }
                for &idx in run {
                    if idx == best_idx {
                        kept.push(idx);
                    } else {
                        let reason = REASON_BURST_THINNED.to_string();
                        skipped.push((clips[idx].id.clone(), reason));
                    }
                }
            }
        }

        run_start = run_end;
    }

    kept
}

/// Returns `true` if `cur` forms a burst continuation of `prev` within `burst_window_ms`
/// and has visual similarity `>= BURST_SIMILARITY_THRESHOLD`.
fn is_burst_pair(
    prev: &Clip,
    cur: &Clip,
    burst_window_ms: i64,
    camera_offsets: &[CameraOffset],
) -> bool {
    let prev_ts = effective_timestamp_millis(prev, camera_offsets);
    let cur_ts = effective_timestamp_millis(cur, camera_offsets);
    let dt = cur_ts.saturating_sub(prev_ts);
    if dt < 0 || dt > burst_window_ms {
        return false;
    }

    let (Some(sig_a), Some(sig_b)) = (clip_visual_signature(prev), clip_visual_signature(cur))
    else {
        return false;
    };

    visual_similarity(sig_a, sig_b) >= BURST_SIMILARITY_THRESHOLD
}

/// Compares two non-favorite burst candidates: higher `overall_score` wins, with deterministic
/// tie-breaking by `clip.id` ascending (smaller ID wins).
fn compare_burst_winner(a: &Clip, b: &Clip) -> Ordering {
    clip_score(a)
        .total_cmp(&clip_score(b))
        .then_with(|| b.id.cmp(&a.id))
}

/// Runs greedy weighted selection within a single cluster (Rules 2, 3, 4 and visual similarity).
fn order_cluster_greedy(
    clips: &[&Clip],
    cluster: &[usize],
    cluster_idx: usize,
    rules: &CutRules,
    ordered: &mut Vec<VarietyChoice>,
    skipped: &mut Vec<(String, String)>,
) {
    let variety = &rules.variety;
    let features: Vec<ClipFeatures<'_>> = cluster
        .iter()
        .enumerate()
        .map(|(cluster_pos, &clip_index)| {
            build_clip_features(clips[clip_index], clip_index, cluster_pos, rules.seed)
        })
        .collect();

    let cluster_has_gps = features.iter().any(|f| f.gps.is_some());
    let is_location_change_cluster = cluster_idx > 0 || cluster_has_gps;

    let mut remaining: Vec<usize> = (0..features.len()).collect();

    // Slot 0: Location-Change Opener (Rule 4).
    let opener_rem_pos = if variety.prefer_wide_on_location_change
        && is_location_change_cluster
        && remaining.len() >= 2
    {
        select_opener_position(&features, &remaining)
    } else {
        0
    };

    let opener_feat_idx = remaining.remove(opener_rem_pos);
    let opener_feat = &features[opener_feat_idx];
    let opener_reason = if opener_feat.cluster_pos > 0 && opener_feat.is_wide_or_drone {
        Some(REASON_WIDE_OPENER.to_string())
    } else {
        None
    };

    ordered.push(VarietyChoice {
        clip_index: opener_feat.clip_index,
        reason: opener_reason,
    });

    let mut last_feat_idx = opener_feat_idx;
    let mut same_cam_loc_streak: u32 = 1;

    while !remaining.is_empty() {
        let last = &features[last_feat_idx];
        let earliest_pos = features[remaining[0]].cluster_pos;

        let mut best_rem_pos = 0usize;
        let mut best_eval = score_candidate(
            last,
            &features[remaining[0]],
            earliest_pos,
            same_cam_loc_streak,
            rules,
        );
        let first_eval = best_eval;

        for (rem_pos, &feat_idx) in remaining.iter().enumerate().skip(1) {
            let cand = &features[feat_idx];
            let best_cand = &features[remaining[best_rem_pos]];
            let eval = score_candidate(last, cand, earliest_pos, same_cam_loc_streak, rules);
            if compare_eval(&eval, cand, &best_eval, best_cand) == Ordering::Greater {
                best_rem_pos = rem_pos;
                best_eval = eval;
            }
        }

        let chosen_feat_idx = remaining.remove(best_rem_pos);
        let chosen = &features[chosen_feat_idx];

        // Skip visually redundant non-favorite clip when no distinct alternative beat it.
        if should_skip_redundant(last, chosen, &features, &remaining, rules) {
            let reason = REASON_SIMILAR_SKIPPED.to_string();
            skipped.push((chosen.clip_id.to_string(), reason));
            continue;
        }

        let reason = if chosen.cluster_pos > earliest_pos {
            explain_reorder(&first_eval, &best_eval)
        } else {
            None
        };

        ordered.push(VarietyChoice {
            clip_index: chosen.clip_index,
            reason,
        });

        if same_camera_and_location(last, chosen) {
            same_cam_loc_streak = same_cam_loc_streak.saturating_add(1);
        } else {
            same_cam_loc_streak = 1;
        }
        last_feat_idx = chosen_feat_idx;
    }
}

/// Score breakdown for a candidate clip during greedy selection.
#[derive(Debug, Clone, Copy)]
struct CandidateEval {
    total: f32,
    sim_penalty: f32,
    cam_penalty: f32,
    motion_term: f32,
}

/// Picks the best opener position in `remaining` when `prefer_wide_on_location_change` is active.
fn select_opener_position(features: &[ClipFeatures<'_>], remaining: &[usize]) -> usize {
    let mut best_pos = 0usize;
    let mut best_score = opener_score(&features[remaining[0]]);

    for (rem_pos, &feat_idx) in remaining.iter().enumerate().skip(1) {
        let cand = &features[feat_idx];
        let cand_score = opener_score(cand);
        let best_cand = &features[remaining[best_pos]];
        let ord = cand_score
            .total_cmp(&best_score)
            .then_with(|| best_cand.tie_hash.cmp(&cand.tie_hash))
            .then_with(|| best_cand.clip_id.cmp(cand.clip_id));
        if ord == Ordering::Greater {
            best_pos = rem_pos;
            best_score = cand_score;
        }
    }

    best_pos
}

/// Computes the opener score for Rule 4 (Location-Change Opener).
fn opener_score(cand: &ClipFeatures<'_>) -> f32 {
    let pos_penalty = 0.04 * (cand.cluster_pos.min(5) as f32);
    let wide_bonus = if cand.is_wide_or_drone { 0.30 } else { 0.0 };
    0.04 * cand.overall_score - pos_penalty + wide_bonus
}

/// Scores a candidate clip relative to the previously selected clip in the cluster.
fn score_candidate(
    last: &ClipFeatures<'_>,
    cand: &ClipFeatures<'_>,
    earliest_pos: usize,
    same_cam_loc_streak: u32,
    rules: &CutRules,
) -> CandidateEval {
    let variety = &rules.variety;
    let pos_delta = cand.cluster_pos.saturating_sub(earliest_pos).min(6) as f32;
    let base_score = 0.04 * cand.overall_score - 0.08 * pos_delta;

    let sim_penalty = if variety.similarity_weight > 0.0 {
        match (last.visual_signature, cand.visual_signature) {
            (Some(sig_a), Some(sig_b)) => {
                let sim = visual_similarity(sig_a, sig_b);
                if sim > SOFT_SIMILARITY_THRESHOLD {
                    -variety.similarity_weight * ((sim - SOFT_SIMILARITY_THRESHOLD) / 0.30)
                } else {
                    0.0
                }
            }
            _ => 0.0,
        }
    } else {
        0.0
    };

    let cam_penalty = if variety.max_consecutive_same_camera_location > 0
        && same_cam_loc_streak >= variety.max_consecutive_same_camera_location
        && same_camera_and_location(last, cand)
    {
        -0.80
    } else {
        0.0
    };

    let motion_term = if variety.motion_alternation_weight > 0.0 {
        let same_extreme = matches!(
            (last.motion_class, cand.motion_class),
            (MotionClass::Static, MotionClass::Static)
                | (MotionClass::Kinetic, MotionClass::Kinetic)
        );
        let repeat_penalty = if same_extreme {
            -variety.motion_alternation_weight * 0.45
        } else {
            0.0
        };
        let motion_delta = (last.mean_motion - cand.mean_motion).abs();
        let contrast_bonus = variety.motion_alternation_weight * 0.25 * motion_delta;
        repeat_penalty + contrast_bonus
    } else {
        0.0
    };

    CandidateEval {
        total: base_score + sim_penalty + cam_penalty + motion_term,
        sim_penalty,
        cam_penalty,
        motion_term,
    }
}

/// Deterministic comparison between two candidate evaluations.
fn compare_eval(
    a_eval: &CandidateEval,
    a: &ClipFeatures<'_>,
    b_eval: &CandidateEval,
    b: &ClipFeatures<'_>,
) -> Ordering {
    a_eval
        .total
        .total_cmp(&b_eval.total)
        .then_with(|| b.tie_hash.cmp(&a.tie_hash))
        .then_with(|| b.clip_id.cmp(a.clip_id))
}

/// Returns `true` if a chosen non-favorite clip is visually redundant with `last` and should
/// be skipped rather than placed back-to-back.
fn should_skip_redundant(
    last: &ClipFeatures<'_>,
    chosen: &ClipFeatures<'_>,
    features: &[ClipFeatures<'_>],
    remaining: &[usize],
    rules: &CutRules,
) -> bool {
    if chosen.is_favorite || rules.variety.similarity_weight < 0.5 {
        return false;
    }

    let (Some(sig_a), Some(sig_b)) = (last.visual_signature, chosen.visual_signature) else {
        return false;
    };

    let sim = visual_similarity(sig_a, sig_b);
    if sim >= HIGH_REDUNDANT_SIMILARITY_THRESHOLD {
        return true;
    }

    if sim >= REDUNDANT_SIMILARITY_THRESHOLD {
        let has_distinct_remaining = remaining.iter().any(|&idx| {
            features[idx].visual_signature.is_none_or(|sig_c| {
                visual_similarity(sig_a, sig_c) < REDUNDANT_SIMILARITY_THRESHOLD
            })
        });
        return has_distinct_remaining;
    }

    false
}

/// Determines the primary German reorder reason when `chosen` overtook `first`.
fn explain_reorder(first: &CandidateEval, chosen: &CandidateEval) -> Option<String> {
    let cam_gain = chosen.cam_penalty - first.cam_penalty;
    let motion_gain = chosen.motion_term - first.motion_term;
    let sim_gain = chosen.sim_penalty - first.sim_penalty;

    if cam_gain > 0.05 && cam_gain >= motion_gain && cam_gain >= sim_gain {
        Some(REASON_CAMERA_SWITCH.to_string())
    } else if motion_gain > 0.05 && motion_gain >= sim_gain {
        Some(REASON_MOTION_CONTRAST.to_string())
    } else if sim_gain > 0.05 {
        Some(REASON_VISUAL_VARIETY.to_string())
    } else {
        None
    }
}

/// Returns `true` if `a` and `b` share the same normalized camera key and location.
fn same_camera_and_location(a: &ClipFeatures<'_>, b: &ClipFeatures<'_>) -> bool {
    if a.camera_key != b.camera_key {
        return false;
    }
    match (a.gps, b.gps) {
        (Some(ga), Some(gb)) => {
            haversine_distance_meters(ga, gb) <= LOCATION_DISTANCE_THRESHOLD_METERS
        }
        _ => true,
    }
}

/// Builds precomputed features for a single candidate clip.
fn build_clip_features<'a>(
    clip: &'a Clip,
    clip_index: usize,
    cluster_pos: usize,
    seed: u64,
) -> ClipFeatures<'a> {
    let mean_motion = clip_mean_motion(clip);
    let motion_class = if mean_motion < STATIC_MOTION_THRESHOLD {
        MotionClass::Static
    } else if mean_motion > KINETIC_MOTION_THRESHOLD {
        MotionClass::Kinetic
    } else {
        MotionClass::Moderate
    };

    let camera_model = clip
        .metadata
        .as_ref()
        .and_then(|meta| meta.camera_model.as_deref());

    ClipFeatures {
        clip_index,
        clip_id: clip.id.as_str(),
        cluster_pos,
        overall_score: clip_score(clip),
        is_favorite: clip.decision == ClipDecision::Favorite,
        is_wide_or_drone: is_wide_or_drone_shot(clip),
        camera_key: normalize_camera_key(camera_model),
        gps: clip_gps(clip),
        mean_motion,
        motion_class,
        visual_signature: clip_visual_signature(clip),
        tie_hash: fnv1a_seeded_hash(seed, &clip.id),
    }
}

/// Returns the clip's effective chronological timestamp in UTC milliseconds.
fn effective_timestamp_millis(clip: &Clip, camera_offsets: &[CameraOffset]) -> i64 {
    effective_clip_timestamp_millis(clip, camera_offsets)
        .unwrap_or_else(|| clip.modified_unix_secs.saturating_mul(1_000))
}

/// Returns the UTC calendar day index for a timestamp in milliseconds.
fn utc_day_index(timestamp_millis: i64) -> i64 {
    timestamp_millis.div_euclid(MILLIS_PER_DAY)
}

/// Returns the clip's optional GPS coordinates.
fn clip_gps(clip: &Clip) -> Option<GpsCoords> {
    clip.metadata.as_ref().and_then(|meta| meta.gps)
}

/// Returns the clip's optional visual signature.
fn clip_visual_signature(clip: &Clip) -> Option<&VisualSignature> {
    clip.analysis
        .as_ref()
        .and_then(|analysis| analysis.visual_signature.as_ref())
}

/// Returns the clip's finite overall quality score, defaulting to `0.5`.
fn clip_score(clip: &Clip) -> f32 {
    clip.analysis
        .as_ref()
        .map(|analysis| analysis.overall_score)
        .filter(|score| score.is_finite())
        .unwrap_or(DEFAULT_SCORE)
}

/// Deterministic 64-bit FNV-1a hash of `(seed, clip_id)` for tie-breaking.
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use chrono::{DateTime, TimeZone, Utc};

    use super::*;
    use crate::models::{
        AnalysisCacheKey, ClipAnalysis, MediaMetadata, Orientation, TimeWindowMetrics,
        VarietyPreset, VarietyRules,
    };

    fn utc_secs(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0)
            .single()
            .expect("valid UTC timestamp")
    }

    fn make_sig(primary_bin: usize, dhash: u64) -> VisualSignature {
        let mut rgb_histogram = [0.0f32; 24];
        rgb_histogram[primary_bin % 24] = 1.0;
        VisualSignature {
            rgb_histogram,
            dhash,
        }
    }

    fn make_variety_clip(
        id: &str,
        ts_secs: i64,
        camera_model: Option<&str>,
        gps: Option<GpsCoords>,
        motion: f32,
        score: f32,
        visual_signature: Option<VisualSignature>,
    ) -> Clip {
        let source_path = PathBuf::from(format!("C:/footage/{id}.mp4"));
        let cache_key = AnalysisCacheKey {
            source_path: source_path.clone(),
            file_size: 2048,
            modified_unix_secs: ts_secs,
        };
        let window = TimeWindowMetrics {
            start_secs: 0.0,
            end_secs: 5.0,
            sharpness: 0.85,
            mean_luma: 0.5,
            clipped_black_ratio: 0.0,
            clipped_white_ratio: 0.0,
            shake_score: 0.05,
            motion_amount: motion,
            is_black: false,
            is_freeze: false,
            scene_change: false,
            audio_rms_db: Some(-20.0),
            speech_activity: false,
            end_click_detected: false,
            quality_score: score,
        };
        Clip {
            id: id.to_string(),
            source_path,
            file_size: 2048,
            modified_unix_secs: ts_secs,
            metadata: Some(MediaMetadata {
                duration_secs: 5.0,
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
                creation_time: Some(utc_secs(ts_secs)),
                camera_model: camera_model.map(str::to_string),
                gps,
                timecode: None,
                timecode_fps_num: None,
                timecode_fps_den: None,
                probe_version: 3,
            }),
            thumbnails: Vec::new(),
            analysis: Some(ClipAnalysis {
                cache_key,
                window_secs: 5.0,
                windows: vec![window],
                overall_score: score,
                mean_audio_rms_db: Some(-20.0),
                visual_signature,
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
    fn test_haversine_and_location_clustering() {
        let loc_a = GpsCoords {
            latitude: 48.137154,
            longitude: 11.576124,
            altitude: None,
        };
        // ~111 m north of loc_a (same cluster).
        let loc_near = GpsCoords {
            latitude: 48.138154,
            longitude: 11.576124,
            altitude: None,
        };
        // ~556 m north of loc_a (new cluster).
        let loc_far = GpsCoords {
            latitude: 48.142154,
            longitude: 11.576124,
            altitude: None,
        };

        let dist_same = haversine_distance_meters(loc_a, loc_a);
        assert!(dist_same.abs() < 1e-6);

        let dist_near = haversine_distance_meters(loc_a, loc_near);
        assert!(dist_near > 80.0 && dist_near < 150.0);

        let dist_far = haversine_distance_meters(loc_a, loc_far);
        assert!(dist_far > 400.0 && dist_far < 700.0);

        // Day 1 starts at 2024-06-01T10:00:00Z = 1_717_236_000.
        let base = 1_717_236_000_i64;
        let cam = Some("iPhone");
        let c0 = make_variety_clip("c0", base, cam, Some(loc_a), 0.3, 0.8, None);
        let c1 = make_variety_clip("c1", base + 60, cam, Some(loc_near), 0.3, 0.8, None);
        // Moved > 250 m -> cluster 1.
        let c2 = make_variety_clip("c2", base + 120, cam, Some(loc_far), 0.3, 0.8, None);
        // 50 min gap -> cluster 2.
        let t3 = base + 120 + 50 * 60;
        let c3 = make_variety_clip("c3", t3, cam, Some(loc_far), 0.3, 0.8, None);
        // Next UTC day -> cluster 3.
        let c4 = make_variety_clip("c4", base + 86_400, cam, Some(loc_far), 0.3, 0.8, None);

        let refs = [&c0, &c1, &c2, &c3, &c4];
        let clusters = cluster_chronological_clips(&refs, &[]);
        assert_eq!(clusters.len(), 4);
        assert_eq!(clusters[0], [0, 1]);
        assert_eq!(clusters[1], [2]);
        assert_eq!(clusters[2], [3]);
        assert_eq!(clusters[3], [4]);
    }

    #[test]
    fn test_burst_thinning_keeps_best_and_favorites() {
        let sig_same = make_sig(2, 0xAAAA_5555_AAAA_5555);
        let sig_fav = make_sig(14, 0x0F0F_F0F0_0F0F_F0F0);
        let base = 1_717_236_000_i64;

        // Burst 1: 3 visually identical clips 2s apart -> keep highest score (b2).
        let cam = Some("Sony");
        let s1 = Some(sig_same.clone());
        let s2 = Some(sig_same.clone());
        let s3 = Some(sig_same);
        let b1 = make_variety_clip("b1", base, cam, None, 0.3, 0.55, s1);
        let b2 = make_variety_clip("b2", base + 2, cam, None, 0.3, 0.92, s2);
        let b3 = make_variety_clip("b3", base + 4, cam, None, 0.3, 0.70, s3);

        // Burst 2 (30s later): 2 favorites + 1 normal clip -> keep BOTH favorites, drop normal.
        let fs1 = Some(sig_fav.clone());
        let fs2 = Some(sig_fav.clone());
        let fs3 = Some(sig_fav);
        let mut f1 = make_variety_clip("f1", base + 30, cam, None, 0.3, 0.60, fs1);
        f1.decision = ClipDecision::Favorite;
        let f2 = make_variety_clip("f2", base + 32, cam, None, 0.3, 0.95, fs2);
        let mut f3 = make_variety_clip("f3", base + 34, cam, None, 0.3, 0.65, fs3);
        f3.decision = ClipDecision::Favorite;

        let rules = CutRules {
            sort_order: SortOrder::Chronological,
            variety: VarietyRules {
                preset: VarietyPreset::Balanced,
                similarity_weight: 0.5,
                motion_alternation_weight: 0.0,
                max_consecutive_same_camera_location: 0,
                prefer_wide_on_location_change: false,
                burst_window_secs: 10.0,
            },
            ..Default::default()
        };

        let refs = [&b1, &b2, &b3, &f1, &f2, &f3];
        let result = order_and_thin_candidates(&refs, &rules, &[]);

        let kept_ids: Vec<&str> = result
            .ordered
            .iter()
            .map(|c| refs[c.clip_index].id.as_str())
            .collect();
        assert_eq!(kept_ids, ["b2", "f1", "f3"]);

        assert_eq!(result.skipped.len(), 3);
        let skipped_ids: Vec<&str> = result.skipped.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(skipped_ids, ["b1", "b3", "f2"]);
        for (_, reason) in &result.skipped {
            assert_eq!(reason, REASON_BURST_THINNED);
        }
    }

    #[test]
    fn test_visual_similarity_avoids_consecutive_similar_clips() {
        let sig_a = make_sig(0, 0x0000_0000_0000_0000);
        let sig_b = make_sig(18, 0xFFFF_FFFF_FFFF_FFFF);
        let base = 1_717_236_000_i64;

        let cam = Some("Cam");
        let sa1 = Some(sig_a.clone());
        let sa2 = Some(sig_a);
        let sb1 = Some(sig_b.clone());
        let sb2 = Some(sig_b);
        let a1 = make_variety_clip("a1", base, cam, None, 0.4, 0.8, sa1);
        let a2 = make_variety_clip("a2", base + 30, cam, None, 0.4, 0.8, sa2);
        let b1 = make_variety_clip("b1", base + 60, cam, None, 0.4, 0.8, sb1);
        let b2 = make_variety_clip("b2", base + 90, cam, None, 0.4, 0.8, sb2);

        let rules = CutRules {
            sort_order: SortOrder::Chronological,
            variety: VarietyRules {
                preset: VarietyPreset::Balanced,
                similarity_weight: 0.6,
                motion_alternation_weight: 0.0,
                max_consecutive_same_camera_location: 0,
                prefer_wide_on_location_change: false,
                burst_window_secs: 0.0,
            },
            ..Default::default()
        };

        let refs = [&a1, &a2, &b1, &b2];
        let result = order_and_thin_candidates(&refs, &rules, &[]);
        let ids: Vec<&str> = result
            .ordered
            .iter()
            .map(|c| refs[c.clip_index].id.as_str())
            .collect();
        assert_eq!(ids, ["a1", "b1", "a2", "b2"]);
        assert!(result.skipped.is_empty());
    }

    #[test]
    fn test_camera_location_streak_limit() {
        let base = 1_717_236_000_i64;
        let a1 = make_variety_clip("a1", base, Some("iPhone 15"), None, 0.4, 0.8, None);
        let a2 = make_variety_clip("a2", base + 20, Some("iPhone 15"), None, 0.4, 0.8, None);
        let b1 = make_variety_clip("b1", base + 40, Some("Sony A7"), None, 0.4, 0.8, None);
        let b2 = make_variety_clip("b2", base + 60, Some("Sony A7"), None, 0.4, 0.8, None);

        let rules = CutRules {
            sort_order: SortOrder::Chronological,
            variety: VarietyRules {
                preset: VarietyPreset::Dynamic,
                similarity_weight: 0.0,
                motion_alternation_weight: 0.0,
                max_consecutive_same_camera_location: 1,
                prefer_wide_on_location_change: false,
                burst_window_secs: 0.0,
            },
            ..Default::default()
        };

        let refs = [&a1, &a2, &b1, &b2];
        let result = order_and_thin_candidates(&refs, &rules, &[]);
        let ids: Vec<&str> = result
            .ordered
            .iter()
            .map(|c| refs[c.clip_index].id.as_str())
            .collect();
        assert_eq!(ids, ["a1", "b1", "a2", "b2"]);
        let reason = result.ordered[1].reason.as_deref();
        assert_eq!(reason, Some(REASON_CAMERA_SWITCH));
    }

    #[test]
    fn test_motion_alternation_avoids_consecutive_static_or_kinetic() {
        let base = 1_717_236_000_i64;
        let s1 = make_variety_clip("s1", base, Some("Cam"), None, 0.10, 0.8, None);
        let s2 = make_variety_clip("s2", base + 20, Some("Cam"), None, 0.12, 0.8, None);
        let k1 = make_variety_clip("k1", base + 40, Some("Cam"), None, 0.88, 0.8, None);
        let k2 = make_variety_clip("k2", base + 60, Some("Cam"), None, 0.90, 0.8, None);

        let rules = CutRules {
            sort_order: SortOrder::Chronological,
            variety: VarietyRules {
                preset: VarietyPreset::Dynamic,
                similarity_weight: 0.0,
                motion_alternation_weight: 0.75,
                max_consecutive_same_camera_location: 0,
                prefer_wide_on_location_change: false,
                burst_window_secs: 0.0,
            },
            ..Default::default()
        };

        let refs = [&s1, &s2, &k1, &k2];
        let result = order_and_thin_candidates(&refs, &rules, &[]);
        let ids: Vec<&str> = result
            .ordered
            .iter()
            .map(|c| refs[c.clip_index].id.as_str())
            .collect();
        assert_eq!(ids, ["s1", "k1", "s2", "k2"]);
        let reason = result.ordered[1].reason.as_deref();
        assert_eq!(reason, Some(REASON_MOTION_CONTRAST));
    }

    #[test]
    fn test_location_change_prefers_drone_wide_opener() {
        let base = 1_717_236_000_i64;
        let loc_a = GpsCoords {
            latitude: 48.137154,
            longitude: 11.576124,
            altitude: None,
        };
        let loc_b = GpsCoords {
            latitude: 48.150000,
            longitude: 11.576124,
            altitude: None,
        };

        // Cluster 0: Location A.
        let phone = Some("iPhone 15");
        let drone = Some("DJI Mavic 3 Pro");
        let a1 = make_variety_clip("a1", base, phone, Some(loc_a), 0.4, 0.8, None);
        // Cluster 1: Location B (> 1 km away) with DJI Mavic clip in 2nd position.
        let b1 = make_variety_clip("b1", base + 60, phone, Some(loc_b), 0.4, 0.8, None);
        let b_drone = make_variety_clip("b_drone", base + 90, drone, Some(loc_b), 0.4, 0.8, None);
        let b2 = make_variety_clip("b2", base + 120, phone, Some(loc_b), 0.4, 0.8, None);

        assert!(is_wide_or_drone_shot(&b_drone));
        assert!(!is_wide_or_drone_shot(&b1));

        let rules = CutRules {
            sort_order: SortOrder::Chronological,
            variety: VarietyRules {
                preset: VarietyPreset::Balanced,
                similarity_weight: 0.0,
                motion_alternation_weight: 0.0,
                max_consecutive_same_camera_location: 0,
                prefer_wide_on_location_change: true,
                burst_window_secs: 0.0,
            },
            ..Default::default()
        };

        let refs = [&a1, &b1, &b_drone, &b2];
        let result = order_and_thin_candidates(&refs, &rules, &[]);
        let ids: Vec<&str> = result
            .ordered
            .iter()
            .map(|c| refs[c.clip_index].id.as_str())
            .collect();
        assert_eq!(ids, ["a1", "b_drone", "b1", "b2"]);
        let reason = result.ordered[1].reason.as_deref();
        assert_eq!(reason, Some(REASON_WIDE_OPENER));
    }

    #[test]
    fn test_300_clips_variety_planning_under_two_seconds() {
        let base = 1_717_236_000_i64;
        let cameras = ["iPhone 15", "Sony A7", "DJI Mini 4 Pro", "GoPro Hero 12"];
        let mut owned: Vec<Clip> = Vec::with_capacity(300);

        for i in 0..300usize {
            let cluster_idx = i / 50;
            let in_cluster = i % 50;
            let ts = base + (cluster_idx as i64) * 3_600 + (in_cluster as i64) * 20;
            let cam = cameras[i % cameras.len()];
            let gps = GpsCoords {
                latitude: 48.10 + (cluster_idx as f64) * 0.02,
                longitude: 11.50,
                altitude: None,
            };
            let motion = if i % 2 == 0 { 0.15 } else { 0.80 };
            let score = 0.55 + ((i % 9) as f32) * 0.04;
            let dhash = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let sig = make_sig(i % 24, dhash);
            let id = format!("clip_{i:03}");
            let clip = make_variety_clip(&id, ts, Some(cam), Some(gps), motion, score, Some(sig));
            owned.push(clip);
        }

        let refs: Vec<&Clip> = owned.iter().collect();
        let rules = CutRules {
            sort_order: SortOrder::Chronological,
            variety: VarietyRules::from_preset(VarietyPreset::Balanced),
            seed: 42,
            ..Default::default()
        };

        let start = Instant::now();
        let first = order_and_thin_candidates(&refs, &rules, &[]);
        let elapsed = start.elapsed();

        assert!(elapsed < Duration::from_secs(2), "too slow: {elapsed:?}");
        assert!(!first.ordered.is_empty());

        let second = order_and_thin_candidates(&refs, &rules, &[]);
        assert_eq!(first, second);
    }
}
