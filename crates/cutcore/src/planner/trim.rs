//! Clip trimming engine: source bounds resolution, scene-safe best-window
//! search, edge cleanup, and audio-aware speech/click adjustments.

use crate::models::{Clip, CutRules, TimeRange, TimeWindowMetrics, TrimMode};

/// Floating-point tolerance in seconds for boundary and duration comparisons.
const EPSILON_SECS: f64 = 1e-6;

/// Floating-point tolerance for treating two candidate quality scores as tied.
const SCORE_TIE_EPSILON: f64 = 1e-9;

/// Shake severity threshold (`>= 0.65`) treated as a bad edge in `CleanEdges` mode.
const BAD_EDGE_SHAKE_THRESHOLD: f32 = 0.65;

/// Minimum quality floor used when trimming bad edges in `CleanEdges` mode.
const MIN_EDGE_QUALITY_FLOOR: f32 = 0.25;

/// Result of selecting In/Out trim points for a single [`Clip`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrimSelection {
    /// Selected In point in seconds within the source clip.
    pub start_secs: f64,
    /// Selected Out point in seconds within the source clip.
    pub end_secs: f64,
    /// Whether trim boundaries were adjusted to protect detected speech.
    pub speech_protected: bool,
    /// Whether one or more trailing stop-button clicks were trimmed off.
    pub end_click_trimmed: bool,
}

#[derive(Debug, Clone, Copy)]
struct ClampedWindow<'a> {
    start_secs: f64,
    end_secs: f64,
    metrics: &'a TimeWindowMetrics,
}

impl<'a> ClampedWindow<'a> {
    fn duration_secs(&self) -> f64 {
        (self.end_secs - self.start_secs).max(0.0)
    }
}

#[derive(Debug, Clone, Copy)]
struct WindowCandidate {
    start_secs: f64,
    end_secs: f64,
    duration_secs: f64,
    score: f64,
}

/// Resolves the effective outer `[start_secs, end_secs]` bounds for `clip`.
///
/// When both media metadata (`duration_secs > 0`) and valid `source_bounds` are
/// present, `source_bounds` are clamped to `[0.0, meta.duration_secs]` so
/// imported FCPXML In/Out limits are respected as hard outer boundaries.
pub fn effective_source_bounds(clip: &Clip) -> Option<TimeRange> {
    if let Some(meta) = clip.metadata.as_ref() {
        if meta.duration_secs.is_finite() && meta.duration_secs > 0.0 {
            if let Some(bounds) = clip.source_bounds.filter(|b| b.is_valid()) {
                let start = bounds.start_secs.clamp(0.0, meta.duration_secs);
                let end = bounds.end_secs.clamp(0.0, meta.duration_secs);
                return if end > start {
                    Some(TimeRange {
                        start_secs: start,
                        end_secs: end,
                    })
                } else {
                    None
                };
            }
            return Some(TimeRange {
                start_secs: 0.0,
                end_secs: meta.duration_secs,
            });
        }
    }

    clip.source_bounds
        .filter(|b| b.is_valid() && b.duration_secs() > 0.0)
}

/// Finds the highest-scoring contiguous time range inside `bounds` without
/// crossing any `scene_change` boundary.
///
/// Candidate subranges must satisfy `duration >= min_secs` (within floating-point
/// tolerance) and, when `max_secs` is provided, `duration <= max_secs`. Scores
/// are computed as the duration-weighted average of window quality scores, with
/// black and frozen windows heavily penalized. Ties are broken by longer
/// duration first, then earlier start time.
pub fn best_window(
    windows: &[TimeWindowMetrics],
    bounds: TimeRange,
    min_secs: f64,
    max_secs: Option<f64>,
) -> Option<TimeRange> {
    let min_secs = sanitize_non_negative(min_secs);
    let max_secs = max_secs.filter(|m| m.is_finite() && *m > 0.0);

    if let Some(max) = max_secs {
        if max + EPSILON_SECS < min_secs {
            return None;
        }
    }

    let clamped = collect_clamped_windows(windows, bounds);
    if clamped.is_empty() {
        return None;
    }

    // Split into scene-contiguous segments. A window with `scene_change == true`
    // always starts a new segment so no returned range ever crosses a scene cut.
    let mut segments: Vec<Vec<ClampedWindow<'_>>> = Vec::new();
    for win in clamped {
        if win.metrics.scene_change || segments.is_empty() {
            segments.push(vec![win]);
        } else if let Some(current) = segments.last_mut() {
            current.push(win);
        }
    }

    let mut best: Option<WindowCandidate> = None;

    for segment in &segments {
        for i in 0..segment.len() {
            let mut weighted_score = 0.0f64;
            let mut total_weight = 0.0f64;

            for (offset, &win) in segment[i..].iter().enumerate() {
                let win_dur = win.duration_secs();
                let win_score = effective_window_score(win.metrics);
                weighted_score += win_score * win_dur;
                total_weight += win_dur;

                let start = segment[i].start_secs;
                let end = win.end_secs;
                let dur = end - start;

                if let Some(max) = max_secs {
                    if dur > max + EPSILON_SECS {
                        // Single window longer than `max_secs`: clamp it to `max_secs`
                        // if `max_secs` still satisfies `min_secs`.
                        if offset == 0 && max + EPSILON_SECS >= min_secs {
                            let clamped_end = (start + max).min(end);
                            let clamped_dur = clamped_end - start;
                            if clamped_dur >= min_secs - EPSILON_SECS {
                                let candidate = WindowCandidate {
                                    start_secs: start,
                                    end_secs: clamped_end,
                                    duration_secs: clamped_dur,
                                    score: win_score,
                                };
                                update_best_candidate(&mut best, candidate);
                            }
                        }
                        break;
                    }
                }

                if dur >= min_secs - EPSILON_SECS {
                    let avg_score = if total_weight > 0.0 {
                        weighted_score / total_weight
                    } else {
                        0.0
                    };
                    let candidate = WindowCandidate {
                        start_secs: start,
                        end_secs: end,
                        duration_secs: dur,
                        score: avg_score,
                    };
                    update_best_candidate(&mut best, candidate);
                }
            }
        }
    }

    best.map(|cand| TimeRange {
        start_secs: cand.start_secs,
        end_secs: cand.end_secs,
    })
}

/// Computes the deterministic [`TrimSelection`] for `clip` under `rules`.
///
/// Respects [`effective_source_bounds`] as hard outer limits, applies either
/// [`TrimMode::CleanEdges`] or [`TrimMode::BestWindow`], and then performs
/// optional audio-aware adjustments (early speech pre-roll, speech protection,
/// and trailing stop-button click removal).
pub fn select_clip_trim(clip: &Clip, rules: &CutRules) -> Option<TrimSelection> {
    let bounds = effective_source_bounds(clip)?;
    let min_secs = sanitize_non_negative(rules.min_clip_duration_secs);
    let max_secs = rules
        .max_clip_duration_secs
        .filter(|m| m.is_finite() && *m > 0.0);

    let fallback_end = |range: TimeRange| -> f64 {
        match max_secs {
            Some(max) => (range.start_secs + max).min(range.end_secs),
            None => range.end_secs,
        }
    };

    let Some(analysis) = clip.analysis.as_ref().filter(|a| !a.windows.is_empty()) else {
        return Some(TrimSelection {
            start_secs: bounds.start_secs,
            end_secs: fallback_end(bounds),
            speech_protected: false,
            end_click_trimmed: false,
        });
    };

    let overlapping = collect_clamped_windows(&analysis.windows, bounds);
    if overlapping.is_empty() {
        return Some(TrimSelection {
            start_secs: bounds.start_secs,
            end_secs: fallback_end(bounds),
            speech_protected: false,
            end_click_trimmed: false,
        });
    }

    let (mut start_secs, mut end_secs) = match rules.trim_mode {
        TrimMode::CleanEdges => {
            let quality_floor = if rules.min_quality_score.is_finite() {
                rules.min_quality_score.max(MIN_EDGE_QUALITY_FLOOR)
            } else {
                MIN_EDGE_QUALITY_FLOOR
            };

            let is_bad_edge = |w: &TimeWindowMetrics| -> bool {
                w.is_black
                    || w.is_freeze
                    || !w.shake_score.is_finite()
                    || w.shake_score >= BAD_EDGE_SHAKE_THRESHOLD
                    || !w.quality_score.is_finite()
                    || w.quality_score < quality_floor
            };

            let first_good = overlapping.iter().position(|w| !is_bad_edge(w.metrics));
            let last_good = overlapping.iter().rposition(|w| !is_bad_edge(w.metrics));

            match (first_good, last_good) {
                (Some(first_idx), Some(last_idx)) if first_idx <= last_idx => {
                    let clean_start = overlapping[first_idx].start_secs;
                    let clean_end = overlapping[last_idx].end_secs;

                    if let Some(max) = max_secs {
                        if clean_end - clean_start > max + EPSILON_SECS {
                            let clean_bounds = TimeRange {
                                start_secs: clean_start,
                                end_secs: clean_end,
                            };
                            if let Some(narrowed) =
                                best_window(&analysis.windows, clean_bounds, min_secs, Some(max))
                            {
                                (narrowed.start_secs, narrowed.end_secs)
                            } else {
                                (clean_start, (clean_start + max).min(clean_end))
                            }
                        } else {
                            (clean_start, clean_end)
                        }
                    } else {
                        (clean_start, clean_end)
                    }
                }
                _ => {
                    if let Some(chosen) = best_window(&analysis.windows, bounds, min_secs, max_secs)
                    {
                        (chosen.start_secs, chosen.end_secs)
                    } else {
                        (bounds.start_secs, fallback_end(bounds))
                    }
                }
            }
        }
        TrimMode::BestWindow => {
            if let Some(chosen) = best_window(&analysis.windows, bounds, min_secs, max_secs) {
                (chosen.start_secs, chosen.end_secs)
            } else {
                (bounds.start_secs, fallback_end(bounds))
            }
        }
    };

    let mut speech_protected = false;
    let mut end_click_trimmed = false;

    if rules.audio_trim.enabled {
        // 1. Early speech pre-roll: pull In point back to keep context before
        // spoken commentary near the beginning of the clip.
        let search_window = sanitize_non_negative(rules.audio_trim.speech_search_window_secs);
        let pre_roll = sanitize_non_negative(rules.audio_trim.speech_pre_roll_secs);

        if let Some(first_speech) = overlapping.iter().find(|w| {
            w.metrics.speech_activity
                && w.start_secs <= bounds.start_secs + search_window + EPSILON_SECS
        }) {
            let pre_roll_start = (first_speech.start_secs - pre_roll).max(bounds.start_secs);
            if start_secs > pre_roll_start + EPSILON_SECS {
                start_secs = pre_roll_start;
                speech_protected = true;
                if end_secs < first_speech.end_secs {
                    end_secs = first_speech.end_secs.min(bounds.end_secs);
                }
            }
        }

        // 2. Speech protection: expand In/Out if either cuts into a contiguous
        // speech run.
        if rules.audio_trim.protect_speech {
            let speech_runs = collect_speech_runs(&overlapping);
            for (run_start, run_end) in speech_runs {
                if start_secs > run_start + EPSILON_SECS && start_secs < run_end - EPSILON_SECS {
                    start_secs = run_start.max(bounds.start_secs);
                    speech_protected = true;
                }
                if end_secs > run_start + EPSILON_SECS && end_secs < run_end - EPSILON_SECS {
                    end_secs = run_end.min(bounds.end_secs);
                    speech_protected = true;
                }
            }
        }

        // 3. End-click removal: trim trailing stop-button clicks unless speech
        // is active in that window.
        if rules.audio_trim.remove_end_clicks {
            for win in overlapping.iter().rev() {
                if win.start_secs >= end_secs - EPSILON_SECS {
                    continue;
                }
                if win.end_secs <= start_secs + EPSILON_SECS {
                    break;
                }
                if win.metrics.end_click_detected && !win.metrics.speech_activity {
                    end_secs = win.start_secs.max(start_secs);
                    end_click_trimmed = true;
                } else {
                    break;
                }
            }
        }
    }

    start_secs = start_secs.clamp(bounds.start_secs, bounds.end_secs);
    end_secs = end_secs.clamp(start_secs, bounds.end_secs);

    Some(TrimSelection {
        start_secs,
        end_secs,
        speech_protected,
        end_click_trimmed,
    })
}

fn collect_clamped_windows(
    windows: &[TimeWindowMetrics],
    bounds: TimeRange,
) -> Vec<ClampedWindow<'_>> {
    if !bounds.is_valid() || bounds.duration_secs() <= 0.0 {
        return Vec::new();
    }

    let mut result: Vec<ClampedWindow<'_>> = windows
        .iter()
        .filter_map(|w| {
            if !w.start_secs.is_finite() || !w.end_secs.is_finite() || w.end_secs <= w.start_secs {
                return None;
            }
            if w.end_secs > bounds.start_secs && w.start_secs < bounds.end_secs {
                let start = w.start_secs.max(bounds.start_secs);
                let end = w.end_secs.min(bounds.end_secs);
                if end > start {
                    return Some(ClampedWindow {
                        start_secs: start,
                        end_secs: end,
                        metrics: w,
                    });
                }
            }
            None
        })
        .collect();

    result.sort_by(|a, b| {
        a.start_secs
            .total_cmp(&b.start_secs)
            .then_with(|| a.end_secs.total_cmp(&b.end_secs))
    });
    result
}

fn collect_speech_runs(windows: &[ClampedWindow<'_>]) -> Vec<(f64, f64)> {
    let mut runs: Vec<(f64, f64)> = Vec::new();
    let mut in_run = false;

    for win in windows {
        if win.metrics.speech_activity {
            if in_run {
                if let Some(last) = runs.last_mut() {
                    last.1 = last.1.max(win.end_secs);
                }
            } else {
                runs.push((win.start_secs, win.end_secs));
                in_run = true;
            }
        } else {
            in_run = false;
        }
    }

    runs
}

fn effective_window_score(w: &TimeWindowMetrics) -> f64 {
    if w.is_black || w.is_freeze {
        return -1.0;
    }
    if w.quality_score.is_finite() {
        f64::from(w.quality_score.clamp(0.0, 1.0))
    } else {
        0.0
    }
}

fn update_best_candidate(best: &mut Option<WindowCandidate>, candidate: WindowCandidate) {
    let replace = match *best {
        None => true,
        Some(current) => is_better_candidate(candidate, current),
    };
    if replace {
        *best = Some(candidate);
    }
}

fn is_better_candidate(candidate: WindowCandidate, current: WindowCandidate) -> bool {
    if (candidate.score - current.score).abs() > SCORE_TIE_EPSILON {
        return candidate.score > current.score;
    }
    if (candidate.duration_secs - current.duration_secs).abs() > EPSILON_SECS {
        return candidate.duration_secs > current.duration_secs;
    }
    candidate.start_secs < current.start_secs
}

fn sanitize_non_negative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AnalysisCacheKey, ClipAnalysis, ClipDecision, MediaMetadata, Orientation};
    use std::path::PathBuf;

    fn make_window(start_secs: f64, end_secs: f64, quality_score: f32) -> TimeWindowMetrics {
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
            audio_rms_db: Some(-20.0),
            speech_activity: false,
            end_click_detected: false,
            quality_score,
        }
    }

    fn make_metadata(duration_secs: f64) -> MediaMetadata {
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

    fn make_clip(duration_secs: f64, windows: Vec<TimeWindowMetrics>) -> Clip {
        let source_path = PathBuf::from("/clips/travel.mp4");
        let cache_key = AnalysisCacheKey {
            source_path: source_path.clone(),
            file_size: 10_000,
            modified_unix_secs: 1_720_000_000,
        };
        let analysis = if windows.is_empty() {
            None
        } else {
            Some(ClipAnalysis {
                cache_key,
                window_secs: 1.0,
                windows,
                overall_score: 0.80,
                mean_audio_rms_db: Some(-20.0),
                visual_signature: None,
            })
        };

        Clip {
            id: "clip-1".to_string(),
            source_path,
            file_size: 10_000,
            modified_unix_secs: 1_720_000_000,
            metadata: Some(make_metadata(duration_secs)),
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
    fn best_window_never_crosses_scene_change() {
        let mut windows = vec![
            make_window(0.0, 1.0, 0.70),
            make_window(1.0, 2.0, 0.90),
            make_window(2.0, 3.0, 0.95), // scene cut here
            make_window(3.0, 4.0, 0.95),
            make_window(4.0, 5.0, 0.60),
        ];
        windows[2].scene_change = true;

        let bounds = TimeRange {
            start_secs: 0.0,
            end_secs: 5.0,
        };

        // Best 2s window in segment 2 is [2.0, 4.0] (avg 0.95); never [1.0, 3.0].
        let selected = best_window(&windows, bounds, 2.0, Some(3.0)).expect("best window");
        assert!((selected.start_secs - 2.0).abs() < 1e-6);
        assert!((selected.end_secs - 4.0).abs() < 1e-6);

        // Requiring 4s cannot succeed because the scene cut splits the 5s clip into 2s + 3s.
        assert!(best_window(&windows, bounds, 4.0, Some(5.0)).is_none());
    }

    #[test]
    fn clean_edges_trims_shaky_and_black_edges_keeping_good_middle() {
        let mut windows = vec![
            make_window(0.0, 1.0, 0.0),  // black start
            make_window(1.0, 2.0, 0.50), // shaky start
            make_window(2.0, 3.0, 0.85), // good
            make_window(3.0, 4.0, 0.88), // good
            make_window(4.0, 5.0, 0.82), // good
            make_window(5.0, 6.0, 0.20), // low quality end
            make_window(6.0, 7.0, 0.0),  // black end
        ];
        windows[0].is_black = true;
        windows[1].shake_score = 0.80;
        windows[6].is_black = true;

        let clip = make_clip(7.0, windows);
        let rules = CutRules::default();

        let sel = select_clip_trim(&clip, &rules).expect("trim selection");
        assert!((sel.start_secs - 2.0).abs() < 1e-6);
        assert!((sel.end_secs - 5.0).abs() < 1e-6);
        assert!(!sel.speech_protected);
        assert!(!sel.end_click_trimmed);
    }

    #[test]
    fn clean_edges_respects_max_clip_duration_secs() {
        let windows = vec![
            make_window(0.0, 1.0, 0.70),
            make_window(1.0, 2.0, 0.95),
            make_window(2.0, 3.0, 0.95),
            make_window(3.0, 4.0, 0.95),
            make_window(4.0, 5.0, 0.65),
            make_window(5.0, 6.0, 0.60),
        ];
        let clip = make_clip(6.0, windows);
        let rules = CutRules {
            trim_mode: TrimMode::CleanEdges,
            min_clip_duration_secs: 2.0,
            max_clip_duration_secs: Some(3.0),
            ..Default::default()
        };

        let sel = select_clip_trim(&clip, &rules).expect("trim selection");
        assert!((sel.start_secs - 1.0).abs() < 1e-6);
        assert!((sel.end_secs - 4.0).abs() < 1e-6);
        assert!((sel.end_secs - sel.start_secs) <= 3.0 + 1e-6);
    }

    #[test]
    fn early_speech_pre_roll_keeps_one_second_before_speech_in_first_six_seconds() {
        let mut windows = vec![
            make_window(0.0, 1.0, 0.20), // shaky/bad intro
            make_window(1.0, 2.0, 0.20), // bad
            make_window(2.0, 3.0, 0.20), // bad (pre-roll region)
            make_window(3.0, 4.0, 0.20), // speech starts at 3.0s
            make_window(4.0, 5.0, 0.85), // good
            make_window(5.0, 6.0, 0.85), // good
            make_window(6.0, 7.0, 0.85), // good
        ];
        windows[3].speech_activity = true;

        let clip = make_clip(7.0, windows);
        let mut rules = CutRules::default();
        rules.audio_trim.enabled = true;
        rules.audio_trim.speech_pre_roll_secs = 1.0;
        rules.audio_trim.speech_search_window_secs = 6.0;

        let sel = select_clip_trim(&clip, &rules).expect("trim selection");
        assert!((sel.start_secs - 2.0).abs() < 1e-6);
        assert!((sel.end_secs - 7.0).abs() < 1e-6);
        assert!(sel.speech_protected);
    }

    #[test]
    fn protect_speech_prevents_mid_speech_start_and_end_cuts() {
        let mut windows = vec![
            make_window(0.0, 1.0, 0.70),
            make_window(1.0, 2.0, 0.70), // speech run [1.0, 5.0]
            make_window(2.0, 3.0, 0.95),
            make_window(3.0, 4.0, 0.95),
            make_window(4.0, 5.0, 0.70),
            make_window(5.0, 6.0, 0.60),
        ];
        windows[1].speech_activity = true;
        windows[2].speech_activity = true;
        windows[3].speech_activity = true;
        windows[4].speech_activity = true;

        let clip = make_clip(6.0, windows);
        let mut rules = CutRules {
            trim_mode: TrimMode::BestWindow,
            min_clip_duration_secs: 2.0,
            max_clip_duration_secs: Some(2.0),
            ..Default::default()
        };
        rules.audio_trim.enabled = true;
        rules.audio_trim.speech_search_window_secs = 0.0; // isolate protect_speech
        rules.audio_trim.protect_speech = true;

        // BestWindow picks [2.0, 4.0], which cuts into speech run [1.0, 5.0] at both ends.
        let sel = select_clip_trim(&clip, &rules).expect("trim selection");
        assert!((sel.start_secs - 1.0).abs() < 1e-6);
        assert!((sel.end_secs - 5.0).abs() < 1e-6);
        assert!(sel.speech_protected);
    }

    #[test]
    fn remove_end_clicks_trims_trailing_click_without_cutting_speech() {
        // Case 1: trailing click without speech is trimmed.
        let mut windows = vec![
            make_window(0.0, 1.0, 0.85),
            make_window(1.0, 2.0, 0.85),
            make_window(2.0, 3.0, 0.85),
            make_window(3.0, 4.0, 0.85),
        ];
        windows[3].end_click_detected = true;

        let clip = make_clip(4.0, windows);
        let rules = CutRules::default();
        let sel = select_clip_trim(&clip, &rules).expect("trim selection");
        assert!((sel.start_secs - 0.0).abs() < 1e-6);
        assert!((sel.end_secs - 3.0).abs() < 1e-6);
        assert!(sel.end_click_trimmed);

        // Case 2: trailing click during active speech is NOT trimmed.
        let mut speech_click_windows = vec![
            make_window(0.0, 1.0, 0.85),
            make_window(1.0, 2.0, 0.85),
            make_window(2.0, 3.0, 0.85),
            make_window(3.0, 4.0, 0.85),
        ];
        speech_click_windows[3].end_click_detected = true;
        speech_click_windows[3].speech_activity = true;

        let speech_clip = make_clip(4.0, speech_click_windows);
        let sel_speech = select_clip_trim(&speech_clip, &rules).expect("trim selection");
        assert!((sel_speech.start_secs - 0.0).abs() < 1e-6);
        assert!((sel_speech.end_secs - 4.0).abs() < 1e-6);
        assert!(!sel_speech.end_click_trimmed);
    }

    #[test]
    fn source_bounds_act_as_hard_outer_limits() {
        let mut windows = vec![
            make_window(0.0, 1.0, 0.99),
            make_window(1.0, 2.0, 0.99),
            make_window(2.0, 3.0, 0.80),
            make_window(3.0, 4.0, 0.85),
            make_window(4.0, 5.0, 0.85),
            make_window(5.0, 6.0, 0.99),
        ];
        // Speech spans [1.0, 6.0], trying to pull trim beyond source_bounds [2.0, 5.0].
        for w in &mut windows[1..] {
            w.speech_activity = true;
        }

        let mut clip = make_clip(6.0, windows);
        clip.source_bounds = Some(TimeRange {
            start_secs: 2.0,
            end_secs: 5.0,
        });

        let bounds = effective_source_bounds(&clip).expect("effective bounds");
        assert!((bounds.start_secs - 2.0).abs() < 1e-6);
        assert!((bounds.end_secs - 5.0).abs() < 1e-6);

        let rules = CutRules {
            trim_mode: TrimMode::BestWindow,
            min_clip_duration_secs: 1.0,
            max_clip_duration_secs: Some(2.0),
            ..Default::default()
        };

        let sel = select_clip_trim(&clip, &rules).expect("trim selection");
        assert!(sel.start_secs >= 2.0 - 1e-6);
        assert!(sel.end_secs <= 5.0 + 1e-6);
    }
}
