//! J/L-cut audio overlap planning, anti-click fades, background music sequencing,
//! and speech-aware automatic music ducking.
//!
//! All calculations are deterministic and pure-Rust so preview playback and
//! DaVinci Resolve FCPXML export share identical audio mix data.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::models::{Clip, CutEntry, CutPlan, CutRules, MusicRules, MusicTrack, TimelineSettings};
use crate::planner::trim::effective_source_bounds;

/// Small floating-point tolerance in seconds for boundary and timestamp comparisons.
const TIME_EPSILON: f64 = 1e-6;

/// Small floating-point tolerance in frames to avoid rounding noise on exact boundaries.
const FRAME_EPSILON: f64 = 1e-9;

/// Minimum mean RMS loudness (in dBFS) treated as prominent ambient audio for J/L-cuts.
const PROMINENT_ATMO_THRESHOLD_DB: f32 = -26.0;

/// Minimum allowed per-clip O-Ton gain adjustment in dB.
const MIN_CLIP_GAIN_DB: f32 = -96.0;

/// Maximum allowed per-clip O-Ton gain adjustment in dB.
const MAX_CLIP_GAIN_DB: f32 = 24.0;

/// Maximum crossfade ratio relative to the shorter of two adjacent music tracks.
const CROSSFADE_MAX_RATIO: f64 = 0.45;

/// Single volume automation keyframe along the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeKeyframe {
    /// Timeline timestamp in seconds.
    pub time_secs: f64,
    /// Relative volume gain in dB at `time_secs`.
    pub gain_db: f32,
}

/// Scheduled placement of a background music track on the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicPlacement {
    /// Identifier of the referenced [`MusicTrack`].
    pub track_id: String,
    /// Original source file path of the music track.
    pub source_path: PathBuf,
    /// Timeline start time in seconds.
    pub timeline_start_secs: f64,
    /// Timeline end time in seconds.
    pub timeline_end_secs: f64,
    /// Start offset inside the source music file in seconds.
    pub source_start_secs: f64,
    /// Played duration of this placement in seconds.
    pub duration_secs: f64,
    /// Base track gain in dB copied from the [`MusicTrack`].
    pub gain_db: f32,
    /// Fade-in duration in seconds at the start of this placement.
    pub fade_in_secs: f64,
    /// Fade-out duration in seconds at the end of this placement.
    pub fade_out_secs: f64,
}

/// Contiguous timeline interval with a static ducked or unducked music gain.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicDuckSegment {
    /// Segment start time on the timeline in seconds.
    pub start_secs: f64,
    /// Segment end time on the timeline in seconds.
    pub end_secs: f64,
    /// Relative ducking gain in dB (`0.0` when unducked, `duck_db` when ducked).
    pub gain_db: f32,
    /// Whether music is ducked during this segment.
    pub is_ducked: bool,
}

/// Timeline marker indicating the start or end of a music ducking region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuckMarker {
    /// Timeline timestamp in seconds.
    pub time_secs: f64,
    /// Human-readable marker label (e.g. `"Ducking Start (-18 dB)"`).
    pub label: String,
    /// `true` for ducking start markers, `false` for ducking end markers.
    pub is_duck_start: bool,
}

/// Complete music sequencing and speech-aware ducking plan for a [`CutPlan`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioMixPlan {
    /// Sequenced background music placements covering the timeline.
    pub music_placements: Vec<MusicPlacement>,
    /// Smooth linear volume automation keyframes for music ducking.
    pub ducking_keyframes: Vec<VolumeKeyframe>,
    /// Contiguous segmented ducking intervals for Resolve fallback export.
    pub ducking_segments: Vec<MusicDuckSegment>,
    /// Timeline markers annotating ducking start/end points.
    pub duck_markers: Vec<DuckMarker>,
}

/// Precomputed immutable audio metadata for a single timeline entry.
struct EntryAudioInfo {
    duration_frames: u32,
    has_speech: bool,
    has_relevant_audio: bool,
    pre_roll_frames: u32,
    post_roll_frames: u32,
    non_speech_head_frames: u32,
    non_speech_tail_frames: u32,
}

/// Applies anti-click audio fades, optional non-speech clip gain attenuation, and
/// speech-safe J/L-cut audio overlap offsets to unlocked timeline entries.
///
/// Locked entries (`entry.locked == true`) are preserved completely untouched.
/// Both `j_cut_frames` and `l_cut_frames` use positive frame magnitudes (`Some(n)`
/// with `n > 0`, or `None` when disabled/clamped to 0).
pub fn apply_jl_cuts_and_fades(
    entries: &mut [CutEntry],
    clips: &[Clip],
    rules: &CutRules,
    timeline: &TimelineSettings,
) {
    if entries.is_empty() || timeline.fps_num == 0 || timeline.fps_den == 0 {
        return;
    }

    let fps = f64::from(timeline.fps_num) / f64::from(timeline.fps_den);
    if !fps.is_finite() || fps <= 0.0 {
        return;
    }

    let clip_map: HashMap<&str, &Clip> = clips.iter().map(|c| (c.id.as_str(), c)).collect();

    let infos: Vec<EntryAudioInfo> = entries
        .iter()
        .map(|entry| {
            let clip = clip_map.get(entry.clip_id.as_str()).copied();
            inspect_entry_audio(entry, clip, fps)
        })
        .collect();

    let count = entries.len();
    for idx in 0..count {
        if entries[idx].locked {
            continue;
        }

        let info = &infos[idx];
        let max_fade = info.duration_frames / 2;
        let fade_frames = rules.jl_cuts.fade_frames.min(max_fade);
        entries[idx].audio_fade_in_frames = fade_frames;
        entries[idx].audio_fade_out_frames = fade_frames;

        if rules.music.enabled
            && !info.has_speech
            && rules.music.non_speech_clip_gain_db.is_finite()
            && rules.music.non_speech_clip_gain_db.abs() > f32::EPSILON
        {
            let base = match entries[idx].gain_db {
                Some(g) if g.is_finite() => g,
                _ => 0.0,
            };
            let combined = (base + rules.music.non_speech_clip_gain_db)
                .clamp(MIN_CLIP_GAIN_DB, MAX_CLIP_GAIN_DB);
            entries[idx].gain_db = Some((combined * 10.0).round() / 10.0);
        }

        if !rules.jl_cuts.enabled || !info.has_relevant_audio {
            entries[idx].j_cut_frames = None;
            entries[idx].l_cut_frames = None;
            continue;
        }

        let j_frames = if idx > 0 && rules.jl_cuts.default_j_frames > 0 {
            let prev = &infos[idx - 1];
            rules
                .jl_cuts
                .default_j_frames
                .min(info.pre_roll_frames)
                .min(prev.duration_frames / 2)
                .min(prev.non_speech_tail_frames)
                .min(i32::MAX as u32)
        } else {
            0
        };

        let l_frames = if idx + 1 < count && rules.jl_cuts.default_l_frames > 0 {
            let next = &infos[idx + 1];
            rules
                .jl_cuts
                .default_l_frames
                .min(info.post_roll_frames)
                .min(next.duration_frames / 2)
                .min(next.non_speech_head_frames)
                .min(i32::MAX as u32)
        } else {
            0
        };

        entries[idx].j_cut_frames = if j_frames > 0 {
            Some(j_frames as i32)
        } else {
            None
        };
        entries[idx].l_cut_frames = if l_frames > 0 {
            Some(l_frames as i32)
        } else {
            None
        };
    }
}

/// Sequences background music tracks across `[0.0, total_video_duration_secs]`
/// with clamped crossfades between consecutive tracks and timeline boundary fades.
pub fn plan_music_sequence(
    tracks: &[MusicTrack],
    music_rules: &MusicRules,
    total_video_duration_secs: f64,
) -> Vec<MusicPlacement> {
    if !music_rules.enabled
        || !total_video_duration_secs.is_finite()
        || total_video_duration_secs <= 0.0
    {
        return Vec::new();
    }

    let valid_tracks: Vec<&MusicTrack> = tracks
        .iter()
        .filter(|t| t.duration_secs.is_finite() && t.duration_secs > 0.0)
        .collect();
    if valid_tracks.is_empty() {
        return Vec::new();
    }

    let fade_in_rule = sanitize_non_negative(music_rules.fade_in_secs);
    let fade_out_rule = sanitize_non_negative(music_rules.fade_out_secs);
    let crossfade_rule = sanitize_non_negative(music_rules.crossfade_secs);

    let mut placements: Vec<MusicPlacement> = Vec::with_capacity(valid_tracks.len());
    let mut cursor = 0.0_f64;

    for track in valid_tracks {
        if cursor + TIME_EPSILON >= total_video_duration_secs {
            break;
        }

        let track_dur = track.duration_secs;
        let gain_db = if track.gain_db.is_finite() {
            track.gain_db
        } else {
            0.0
        };

        if let Some(prev) = placements.last_mut() {
            let max_cf = prev.duration_secs.min(track_dur) * CROSSFADE_MAX_RATIO;
            let cf = crossfade_rule.min(max_cf);
            let start = (cursor - cf).max(0.0);
            let overlap = (cursor - start).max(0.0);
            let end = (start + track_dur).min(total_video_duration_secs);
            let dur = end - start;
            if dur <= TIME_EPSILON {
                break;
            }

            prev.fade_out_secs = overlap.min(prev.duration_secs);
            placements.push(MusicPlacement {
                track_id: track.id.clone(),
                source_path: track.source_path.clone(),
                timeline_start_secs: start,
                timeline_end_secs: end,
                source_start_secs: 0.0,
                duration_secs: dur,
                gain_db,
                fade_in_secs: overlap.min(dur),
                fade_out_secs: 0.0,
            });
            cursor = end;
        } else {
            let start = 0.0;
            let end = track_dur.min(total_video_duration_secs);
            let dur = end - start;
            if dur <= TIME_EPSILON {
                break;
            }

            placements.push(MusicPlacement {
                track_id: track.id.clone(),
                source_path: track.source_path.clone(),
                timeline_start_secs: start,
                timeline_end_secs: end,
                source_start_secs: 0.0,
                duration_secs: dur,
                gain_db,
                fade_in_secs: fade_in_rule.min(dur),
                fade_out_secs: 0.0,
            });
            cursor = end;
        }
    }

    if let Some(last) = placements.last_mut() {
        last.fade_out_secs = fade_out_rule.min(last.duration_secs);
    }

    placements
}

/// Computes the complete [`AudioMixPlan`] (music placements, ducking keyframes,
/// segmented ducking fallback, and German ducking markers) for `plan`.
pub fn compute_audio_mix_plan(
    plan: &CutPlan,
    clips: &[Clip],
    music_tracks: &[MusicTrack],
    music_rules: &MusicRules,
) -> AudioMixPlan {
    let total_duration = plan.total_duration.to_seconds();
    if !music_rules.enabled || !total_duration.is_finite() || total_duration <= 0.0 {
        return AudioMixPlan::default();
    }

    let music_placements = plan_music_sequence(music_tracks, music_rules, total_duration);
    if !music_rules.ducking_enabled {
        return AudioMixPlan {
            music_placements,
            ducking_keyframes: Vec::new(),
            ducking_segments: Vec::new(),
            duck_markers: Vec::new(),
        };
    }

    let raw_speech = collect_timeline_speech_intervals(plan, clips);
    let duck_regions = expand_and_merge_intervals(&raw_speech, music_rules, total_duration);
    let duck_db = if music_rules.duck_db.is_finite() {
        music_rules
            .duck_db
            .clamp(MIN_CLIP_GAIN_DB, MAX_CLIP_GAIN_DB)
    } else {
        -18.0
    };

    let ducking_segments = build_ducking_segments(&duck_regions, total_duration, duck_db);
    let ramp_secs = sanitize_non_negative(music_rules.duck_ramp_secs);
    let ducking_keyframes =
        build_ducking_keyframes(&duck_regions, total_duration, duck_db, ramp_secs);
    let duck_markers = build_duck_markers(&duck_regions, duck_db);

    AudioMixPlan {
        music_placements,
        ducking_keyframes,
        ducking_segments,
        duck_markers,
    }
}

/// Inspects a single [`CutEntry`] and its backing [`Clip`] to derive frame-accurate
/// audio capabilities, pre/post-roll headroom, and speech-free head/tail margins.
fn inspect_entry_audio(entry: &CutEntry, clip: Option<&Clip>, fps: f64) -> EntryAudioInfo {
    let in_secs = entry.in_point.to_seconds().max(0.0);
    let dur_secs = entry.duration.to_seconds().max(0.0);
    let out_secs = in_secs + dur_secs;
    let duration_frames = seconds_to_frames_rounded(dur_secs, fps);

    let has_audio_stream = match clip.and_then(|c| c.metadata.as_ref()) {
        Some(meta) => meta.has_audio,
        None => true,
    };

    let (pre_roll_secs, post_roll_secs) = match clip.and_then(effective_source_bounds) {
        Some(bounds) => (
            (in_secs - bounds.start_secs).max(0.0),
            (bounds.end_secs - out_secs).max(0.0),
        ),
        None => (in_secs.max(0.0), 0.0),
    };

    let mut first_speech_start: Option<f64> = None;
    let mut last_speech_end: Option<f64> = None;
    let mut rms_sum = 0.0_f64;
    let mut rms_count = 0_usize;

    if let Some(analysis) = clip.and_then(|c| c.analysis.as_ref()) {
        for w in &analysis.windows {
            if !w.start_secs.is_finite() || !w.end_secs.is_finite() || w.end_secs <= w.start_secs {
                continue;
            }
            if w.end_secs <= in_secs + TIME_EPSILON || w.start_secs >= out_secs - TIME_EPSILON {
                continue;
            }

            let clamped_start = w.start_secs.max(in_secs);
            let clamped_end = w.end_secs.min(out_secs);
            if clamped_end <= clamped_start + TIME_EPSILON {
                continue;
            }

            if w.speech_activity {
                first_speech_start = Some(match first_speech_start {
                    Some(prev) => prev.min(clamped_start),
                    None => clamped_start,
                });
                last_speech_end = Some(match last_speech_end {
                    Some(prev) => prev.max(clamped_end),
                    None => clamped_end,
                });
            }

            if let Some(rms) = w.audio_rms_db {
                if rms.is_finite() {
                    rms_sum += f64::from(rms);
                    rms_count += 1;
                }
            }
        }
    }

    let window_has_speech = first_speech_start.is_some();
    let has_speech = window_has_speech || entry.speech_protected;

    let mean_rms_db = if rms_count > 0 {
        Some((rms_sum / rms_count as f64) as f32)
    } else {
        clip.and_then(|c| c.analysis.as_ref())
            .and_then(|a| a.mean_audio_rms_db)
            .filter(|rms| rms.is_finite())
    };

    let has_prominent_atmo = mean_rms_db.is_some_and(|rms| rms >= PROMINENT_ATMO_THRESHOLD_DB);
    let has_relevant_audio = has_audio_stream && (has_speech || has_prominent_atmo);

    let (head_secs, tail_secs) = match (first_speech_start, last_speech_end) {
        (Some(first), Some(last)) => ((first - in_secs).max(0.0), (out_secs - last).max(0.0)),
        _ if entry.speech_protected => (0.0, 0.0),
        _ => (dur_secs, dur_secs),
    };

    EntryAudioInfo {
        duration_frames,
        has_speech,
        has_relevant_audio,
        pre_roll_frames: seconds_to_frames_floor(pre_roll_secs, fps),
        post_roll_frames: seconds_to_frames_floor(post_roll_secs, fps),
        non_speech_head_frames: seconds_to_frames_floor(head_secs, fps),
        non_speech_tail_frames: seconds_to_frames_floor(tail_secs, fps),
    }
}

/// Collects raw timeline-space speech intervals `(start_secs, end_secs)` from `plan.entries`.
fn collect_timeline_speech_intervals(plan: &CutPlan, clips: &[Clip]) -> Vec<(f64, f64)> {
    let clip_map: HashMap<&str, &Clip> = clips.iter().map(|c| (c.id.as_str(), c)).collect();

    let mut intervals: Vec<(f64, f64)> = Vec::new();

    for entry in &plan.entries {
        let tl_start = entry.timeline_offset.to_seconds().max(0.0);
        let dur = entry.duration.to_seconds().max(0.0);
        if dur <= TIME_EPSILON {
            continue;
        }
        let in_secs = entry.in_point.to_seconds().max(0.0);
        let out_secs = in_secs + dur;
        let clip = clip_map.get(entry.clip_id.as_str()).copied();

        let mut found_window = false;
        if let Some(analysis) = clip.and_then(|c| c.analysis.as_ref()) {
            for w in &analysis.windows {
                if !w.speech_activity
                    || !w.start_secs.is_finite()
                    || !w.end_secs.is_finite()
                    || w.end_secs <= w.start_secs
                {
                    continue;
                }
                let clamped_start = w.start_secs.max(in_secs);
                let clamped_end = w.end_secs.min(out_secs);
                if clamped_end <= clamped_start + TIME_EPSILON {
                    continue;
                }
                let mapped_start = tl_start + (clamped_start - in_secs);
                let mapped_end = tl_start + (clamped_end - in_secs);
                intervals.push((mapped_start, mapped_end));
                found_window = true;
            }
        }

        if !found_window && entry.speech_protected {
            intervals.push((tl_start, tl_start + dur));
        }
    }

    intervals
}

/// Expands raw speech intervals by lead-in / hold-out, clamps to `[0.0, total_duration]`,
/// sorts, and bridges gaps `<= gap_bridge_secs`.
fn expand_and_merge_intervals(
    raw: &[(f64, f64)],
    music_rules: &MusicRules,
    total_duration: f64,
) -> Vec<(f64, f64)> {
    if raw.is_empty() {
        return Vec::new();
    }

    let lead_in = sanitize_non_negative(music_rules.duck_lead_in_secs);
    let hold_out = sanitize_non_negative(music_rules.duck_hold_out_secs);
    let gap_bridge = sanitize_non_negative(music_rules.gap_bridge_secs);

    let mut expanded: Vec<(f64, f64)> = raw
        .iter()
        .filter_map(|&(start, end)| {
            let s = (start - lead_in).clamp(0.0, total_duration);
            let e = (end + hold_out).clamp(0.0, total_duration);
            if e > s + TIME_EPSILON {
                Some((s, e))
            } else {
                None
            }
        })
        .collect();

    expanded.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(expanded.len());
    for (start, end) in expanded {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 + gap_bridge + TIME_EPSILON {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }

    merged
}

/// Builds contiguous [`MusicDuckSegment`] intervals covering `[0.0, total_duration]`.
fn build_ducking_segments(
    duck_regions: &[(f64, f64)],
    total_duration: f64,
    duck_db: f32,
) -> Vec<MusicDuckSegment> {
    let mut segments: Vec<MusicDuckSegment> = Vec::new();
    let mut cursor = 0.0_f64;

    for &(start, end) in duck_regions {
        if start > cursor + TIME_EPSILON {
            segments.push(MusicDuckSegment {
                start_secs: cursor,
                end_secs: start,
                gain_db: 0.0,
                is_ducked: false,
            });
        }
        segments.push(MusicDuckSegment {
            start_secs: start,
            end_secs: end,
            gain_db: duck_db,
            is_ducked: true,
        });
        cursor = end;
    }

    if cursor + TIME_EPSILON < total_duration {
        segments.push(MusicDuckSegment {
            start_secs: cursor,
            end_secs: total_duration,
            gain_db: 0.0,
            is_ducked: false,
        });
    }

    segments
}

/// Builds sorted, deduplicated [`VolumeKeyframe`] points with smooth linear ramps.
fn build_ducking_keyframes(
    duck_regions: &[(f64, f64)],
    total_duration: f64,
    duck_db: f32,
    ramp_secs: f64,
) -> Vec<VolumeKeyframe> {
    if duck_regions.is_empty() {
        return vec![
            VolumeKeyframe {
                time_secs: 0.0,
                gain_db: 0.0,
            },
            VolumeKeyframe {
                time_secs: total_duration,
                gain_db: 0.0,
            },
        ];
    }

    let mut raw: Vec<VolumeKeyframe> = Vec::with_capacity(duck_regions.len() * 4 + 2);

    if duck_regions[0].0 > TIME_EPSILON {
        raw.push(VolumeKeyframe {
            time_secs: 0.0,
            gain_db: 0.0,
        });
    }

    for &(start, end) in duck_regions {
        let region_dur = (end - start).max(0.0);
        let has_start_ramp = start > TIME_EPSILON;
        let has_end_ramp = end + TIME_EPSILON < total_duration;
        let max_ramp = if has_start_ramp && has_end_ramp {
            region_dur * 0.5
        } else {
            region_dur
        };
        let eff_ramp = ramp_secs.min(max_ramp);

        if has_start_ramp && eff_ramp > TIME_EPSILON {
            raw.push(VolumeKeyframe {
                time_secs: start,
                gain_db: 0.0,
            });
            raw.push(VolumeKeyframe {
                time_secs: start + eff_ramp,
                gain_db: duck_db,
            });
        } else {
            raw.push(VolumeKeyframe {
                time_secs: start,
                gain_db: duck_db,
            });
        }

        if has_end_ramp && eff_ramp > TIME_EPSILON {
            raw.push(VolumeKeyframe {
                time_secs: end - eff_ramp,
                gain_db: duck_db,
            });
            raw.push(VolumeKeyframe {
                time_secs: end,
                gain_db: 0.0,
            });
        } else {
            raw.push(VolumeKeyframe {
                time_secs: end,
                gain_db: duck_db,
            });
        }
    }

    if let Some(&(_, last_end)) = duck_regions.last() {
        if last_end + TIME_EPSILON < total_duration {
            raw.push(VolumeKeyframe {
                time_secs: total_duration,
                gain_db: 0.0,
            });
        }
    }

    raw.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));

    let mut deduped: Vec<VolumeKeyframe> = Vec::with_capacity(raw.len());
    for kf in raw {
        if let Some(prev) = deduped.last_mut() {
            if (kf.time_secs - prev.time_secs).abs() <= TIME_EPSILON {
                prev.gain_db = kf.gain_db;
                continue;
            }
        }
        deduped.push(kf);
    }

    deduped
}

/// Builds German [`DuckMarker`] annotations at the start and end of each duck region.
fn build_duck_markers(duck_regions: &[(f64, f64)], duck_db: f32) -> Vec<DuckMarker> {
    let start_label = format!("Ducking Start ({})", format_db_label(duck_db));
    let end_label = "Ducking Ende (0 dB)".to_string();

    let mut markers: Vec<DuckMarker> = Vec::with_capacity(duck_regions.len() * 2);
    for &(start, end) in duck_regions {
        markers.push(DuckMarker {
            time_secs: start,
            label: start_label.clone(),
            is_duck_start: true,
        });
        markers.push(DuckMarker {
            time_secs: end,
            label: end_label.clone(),
            is_duck_start: false,
        });
    }
    markers
}

/// Formats a dB gain value concisely (e.g. `"-18 dB"` or `"-12.5 dB"`).
fn format_db_label(db: f32) -> String {
    let rounded = (db * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 1e-4 {
        format!("{} dB", rounded.round() as i32)
    } else {
        format!("{rounded:.1} dB")
    }
}

/// Converts a non-negative duration in seconds to rounded `u32` frames.
fn seconds_to_frames_rounded(secs: f64, fps: f64) -> u32 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    let frames = (secs * fps).round();
    if !frames.is_finite() || frames <= 0.0 {
        0
    } else if frames >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        frames as u32
    }
}

/// Converts a non-negative headroom duration in seconds to floored `u32` frames.
fn seconds_to_frames_floor(secs: f64, fps: f64) -> u32 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    let frames = (secs * fps + FRAME_EPSILON).floor();
    if !frames.is_finite() || frames <= 0.0 {
        0
    } else if frames >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        frames as u32
    }
}

/// Returns `value` clamped to `>= 0.0`, or `0.0` if non-finite.
fn sanitize_non_negative(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::Utc;

    use super::*;
    use crate::models::{
        AnalysisCacheKey, ClipAnalysis, ClipDecision, JlCutRules, MediaMetadata, Orientation,
        RationalTime, TimeWindowMetrics,
    };

    fn make_window(
        start_secs: f64,
        end_secs: f64,
        rms_db: Option<f32>,
        speech_activity: bool,
    ) -> TimeWindowMetrics {
        TimeWindowMetrics {
            start_secs,
            end_secs,
            sharpness: 0.8,
            mean_luma: 0.5,
            clipped_black_ratio: 0.0,
            clipped_white_ratio: 0.0,
            shake_score: 0.05,
            motion_amount: 0.2,
            is_black: false,
            is_freeze: false,
            scene_change: false,
            audio_rms_db: rms_db,
            speech_activity,
            end_click_detected: false,
            quality_score: 0.85,
        }
    }

    fn make_clip(
        id: &str,
        duration_secs: f64,
        has_audio: bool,
        windows: Vec<TimeWindowMetrics>,
        mean_rms_db: Option<f32>,
    ) -> Clip {
        let source_path = PathBuf::from(format!("C:/footage/{id}.mp4"));
        let cache_key = AnalysisCacheKey {
            source_path: source_path.clone(),
            file_size: 4096,
            modified_unix_secs: 1_700_000_000,
        };
        Clip {
            id: id.to_string(),
            source_path,
            file_size: 4096,
            modified_unix_secs: 1_700_000_000,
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
                has_audio,
                audio_sample_rate: if has_audio { Some(48_000) } else { None },
                audio_channels: if has_audio { Some(2) } else { None },
                creation_time: None,
                camera_model: None,
                gps: None,
                timecode: None,
                timecode_fps_num: None,
                timecode_fps_den: None,
                probe_version: 3,
            }),
            thumbnails: Vec::new(),
            analysis: Some(ClipAnalysis {
                cache_key,
                window_secs: 0.5,
                windows,
                overall_score: 0.85,
                mean_audio_rms_db: mean_rms_db,
                visual_signature: None,
            }),
            decision: ClipDecision::Keep,
            user_overridden: false,
            rejection_reasons: Vec::new(),
            timeline_index: None,
            source_bounds: None,
            probe_error: None,
        }
    }

    fn make_entry(
        clip_id: &str,
        in_frames: i64,
        dur_frames: i64,
        offset_frames: i64,
        speech_protected: bool,
    ) -> CutEntry {
        CutEntry {
            clip_id: clip_id.to_string(),
            source_path: PathBuf::from(format!("C:/footage/{clip_id}.mp4")),
            in_point: RationalTime::from_frames(in_frames, 25, 1).expect("in"),
            duration: RationalTime::from_frames(dur_frames, 25, 1).expect("dur"),
            timeline_offset: RationalTime::from_frames(offset_frames, 25, 1).expect("off"),
            gain_db: None,
            speech_protected,
            end_click_trimmed: false,
            locked: false,
            j_cut_frames: None,
            l_cut_frames: None,
            audio_fade_in_frames: 0,
            audio_fade_out_frames: 0,
            skip_or_move_reason: None,
        }
    }

    fn make_plan(entries: Vec<CutEntry>, total_frames: i64) -> CutPlan {
        CutPlan {
            created_at: Utc::now(),
            seed: 42,
            timeline: TimelineSettings::default(),
            total_duration: RationalTime::from_frames(total_frames, 25, 1).expect("total"),
            entries,
            excluded_clip_ids: Vec::new(),
            skipped_clip_reasons: BTreeMap::new(),
        }
    }

    fn make_music_track(id: &str, duration_secs: f64, gain_db: f32) -> MusicTrack {
        MusicTrack {
            id: id.to_string(),
            source_path: PathBuf::from(format!("C:/music/{id}.mp3")),
            duration_secs,
            gain_db,
            beats_secs: Vec::new(),
        }
    }

    #[test]
    fn jl_cuts_apply_positive_magnitudes_with_pre_and_post_roll() {
        let c1 = make_clip(
            "c1",
            10.0,
            true,
            vec![make_window(0.0, 10.0, Some(-35.0), false)],
            Some(-35.0),
        );
        let c2 = make_clip(
            "c2",
            10.0,
            true,
            vec![make_window(2.0, 6.0, Some(-18.0), true)],
            Some(-18.0),
        );
        let c3 = make_clip(
            "c3",
            10.0,
            true,
            vec![make_window(0.0, 10.0, Some(-35.0), false)],
            Some(-35.0),
        );

        let mut entries = [
            make_entry("c1", 0, 100, 0, false),
            make_entry("c2", 50, 100, 100, true),
            make_entry("c3", 0, 100, 200, false),
        ];
        let rules = CutRules {
            jl_cuts: JlCutRules {
                enabled: true,
                default_j_frames: 10,
                default_l_frames: 12,
                fade_frames: 3,
            },
            ..Default::default()
        };
        let clips = [c1, c2, c3];
        let timeline = TimelineSettings::default();

        apply_jl_cuts_and_fades(&mut entries, &clips, &rules, &timeline);

        assert_eq!(entries[0].j_cut_frames, None);
        assert_eq!(entries[0].l_cut_frames, None);
        assert_eq!(entries[1].j_cut_frames, Some(10));
        assert_eq!(entries[1].l_cut_frames, Some(12));
        assert_eq!(entries[2].j_cut_frames, None);
        assert_eq!(entries[2].l_cut_frames, None);
        assert_eq!(entries[1].audio_fade_in_frames, 3);
        assert_eq!(entries[1].audio_fade_out_frames, 3);
    }

    #[test]
    fn jl_cuts_clamp_to_available_pre_post_roll_and_half_neighbor() {
        // c2 has 4 frames pre-roll (in=4) and 6 frames post-roll (out=54 of 60 frames).
        let c1 = make_clip(
            "c1",
            4.0,
            true,
            vec![make_window(0.0, 4.0, Some(-35.0), false)],
            Some(-35.0),
        );
        let c2 = make_clip(
            "c2",
            2.4,
            true,
            vec![make_window(0.0, 2.4, Some(-20.0), false)],
            Some(-20.0),
        );
        let c3 = make_clip(
            "c3",
            4.0,
            true,
            vec![make_window(0.0, 4.0, Some(-35.0), false)],
            Some(-35.0),
        );

        // c3 duration is 10 frames -> half is 5 frames (< 6 post-roll).
        let mut entries = [
            make_entry("c1", 0, 50, 0, false),
            make_entry("c2", 4, 50, 50, false),
            make_entry("c3", 0, 10, 100, false),
        ];
        let rules = CutRules {
            jl_cuts: JlCutRules {
                enabled: true,
                default_j_frames: 15,
                default_l_frames: 15,
                fade_frames: 4,
            },
            ..Default::default()
        };
        let clips = [c1, c2, c3];
        let timeline = TimelineSettings::default();

        apply_jl_cuts_and_fades(&mut entries, &clips, &rules, &timeline);

        // J clamped by 4 frames pre-roll; L clamped by c3_dur/2 = 5 frames.
        assert_eq!(entries[1].j_cut_frames, Some(4));
        assert_eq!(entries[1].l_cut_frames, Some(5));
        // Anti-click fade on 10-frame c3 clamped to 4 (<= 5).
        assert_eq!(entries[2].audio_fade_in_frames, 4);
    }

    #[test]
    fn jl_cuts_protect_neighbor_speech_boundaries() {
        // c1 (0..4s) has speech ending at 3.8s -> 0.2s = 5 frames silent tail.
        let c1 = make_clip(
            "c1",
            6.0,
            true,
            vec![make_window(2.0, 3.8, Some(-18.0), true)],
            Some(-18.0),
        );
        // c2 (2..6s of 10s) has prominent atmo (-22 dB).
        let c2 = make_clip(
            "c2",
            10.0,
            true,
            vec![make_window(0.0, 10.0, Some(-22.0), false)],
            Some(-22.0),
        );
        // c3 (0..4s) has speech starting at 0.12s -> 3 frames silent head.
        let c3 = make_clip(
            "c3",
            6.0,
            true,
            vec![make_window(0.12, 2.0, Some(-18.0), true)],
            Some(-18.0),
        );

        let mut entries = [
            make_entry("c1", 0, 100, 0, true),
            make_entry("c2", 50, 100, 100, false),
            make_entry("c3", 0, 100, 200, true),
        ];
        let rules = CutRules {
            jl_cuts: JlCutRules {
                enabled: true,
                default_j_frames: 10,
                default_l_frames: 10,
                fade_frames: 3,
            },
            ..Default::default()
        };
        let clips = [c1, c2, c3];
        let timeline = TimelineSettings::default();

        apply_jl_cuts_and_fades(&mut entries, &clips, &rules, &timeline);

        assert_eq!(entries[1].j_cut_frames, Some(5));
        assert_eq!(entries[1].l_cut_frames, Some(3));
    }

    #[test]
    fn locked_entries_are_completely_untouched() {
        let c1 = make_clip(
            "c1",
            10.0,
            true,
            vec![make_window(0.0, 10.0, Some(-30.0), false)],
            Some(-30.0),
        );
        let c2 = make_clip(
            "c2",
            10.0,
            true,
            vec![make_window(0.0, 10.0, Some(-30.0), false)],
            Some(-30.0),
        );

        let mut locked = make_entry("c2", 25, 100, 100, false);
        locked.locked = true;
        locked.j_cut_frames = Some(7);
        locked.l_cut_frames = Some(9);
        locked.audio_fade_in_frames = 1;
        locked.audio_fade_out_frames = 2;
        locked.gain_db = Some(3.5);

        let mut entries = [make_entry("c1", 0, 100, 0, false), locked.clone()];
        let rules = CutRules {
            jl_cuts: JlCutRules {
                enabled: false,
                default_j_frames: 10,
                default_l_frames: 10,
                fade_frames: 5,
            },
            music: MusicRules {
                enabled: true,
                non_speech_clip_gain_db: -6.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let clips = [c1, c2];
        let timeline = TimelineSettings::default();

        apply_jl_cuts_and_fades(&mut entries, &clips, &rules, &timeline);

        assert_eq!(entries[1], locked);
        // Unlocked c1 receives anti-click fades and non-speech gain.
        assert_eq!(entries[0].audio_fade_in_frames, 5);
        assert_eq!(entries[0].audio_fade_out_frames, 5);
        assert_eq!(entries[0].gain_db, Some(-6.0));
    }

    #[test]
    fn anti_click_fades_clamp_to_half_duration_and_non_speech_gain_combines() {
        let c_short = make_clip(
            "short",
            2.0,
            true,
            vec![make_window(0.0, 2.0, Some(-30.0), false)],
            Some(-30.0),
        );
        let c_speech = make_clip(
            "speech",
            4.0,
            true,
            vec![make_window(1.0, 2.0, Some(-18.0), true)],
            Some(-18.0),
        );

        let mut short_entry = make_entry("short", 0, 4, 0, false);
        short_entry.gain_db = Some(2.0);
        let mut speech_entry = make_entry("speech", 0, 100, 4, true);
        speech_entry.gain_db = Some(1.5);

        let mut entries = [short_entry, speech_entry];
        let rules = CutRules {
            jl_cuts: JlCutRules {
                enabled: false,
                fade_frames: 5,
                ..Default::default()
            },
            music: MusicRules {
                enabled: true,
                non_speech_clip_gain_db: -6.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let clips = [c_short, c_speech];
        let timeline = TimelineSettings::default();

        apply_jl_cuts_and_fades(&mut entries, &clips, &rules, &timeline);

        // 4-frame clip clamps 5-frame fade to 2 frames.
        assert_eq!(entries[0].audio_fade_in_frames, 2);
        assert_eq!(entries[0].audio_fade_out_frames, 2);
        // Non-speech clip combines +2.0 dB with -6.0 dB => -4.0 dB.
        assert_eq!(entries[0].gain_db, Some(-4.0));
        // Speech clip keeps its original +1.5 dB untouched.
        assert_eq!(entries[1].gain_db, Some(1.5));
    }

    #[test]
    fn music_sequence_handles_crossfade_clamping_and_final_trim() {
        let tracks = [
            make_music_track("m1", 10.0, -3.0),
            make_music_track("m2", 10.0, -1.5),
            make_music_track("m3", 10.0, 0.0),
        ];
        let rules = MusicRules {
            enabled: true,
            fade_in_secs: 1.5,
            fade_out_secs: 2.0,
            crossfade_secs: 2.0,
            ..Default::default()
        };

        let placements = plan_music_sequence(&tracks, &rules, 15.0);
        assert_eq!(placements.len(), 2);

        let p0 = &placements[0];
        assert_eq!(p0.track_id, "m1");
        assert!((p0.timeline_start_secs - 0.0).abs() < 1e-6);
        assert!((p0.timeline_end_secs - 10.0).abs() < 1e-6);
        assert!((p0.duration_secs - 10.0).abs() < 1e-6);
        assert!((p0.fade_in_secs - 1.5).abs() < 1e-6);
        assert!((p0.fade_out_secs - 2.0).abs() < 1e-6);
        assert!((p0.gain_db - (-3.0)).abs() < 1e-6);

        let p1 = &placements[1];
        assert_eq!(p1.track_id, "m2");
        assert!((p1.timeline_start_secs - 8.0).abs() < 1e-6);
        assert!((p1.timeline_end_secs - 15.0).abs() < 1e-6);
        assert!((p1.duration_secs - 7.0).abs() < 1e-6);
        assert!((p1.fade_in_secs - 2.0).abs() < 1e-6);
        assert!((p1.fade_out_secs - 2.0).abs() < 1e-6);
        assert!((p1.gain_db - (-1.5)).abs() < 1e-6);
    }

    #[test]
    fn music_sequence_clamps_excessive_crossfade_to_ratio_and_empty_when_disabled() {
        let tracks = [
            make_music_track("short1", 4.0, 0.0),
            make_music_track("short2", 4.0, 0.0),
        ];
        let mut rules = MusicRules {
            enabled: false,
            crossfade_secs: 5.0,
            fade_in_secs: 1.0,
            fade_out_secs: 1.0,
            ..Default::default()
        };

        assert!(plan_music_sequence(&tracks, &rules, 10.0).is_empty());

        rules.enabled = true;
        let placements = plan_music_sequence(&tracks, &rules, 10.0);
        assert_eq!(placements.len(), 2);
        // 4.0 * 0.45 = 1.8s max crossfade.
        assert!((placements[0].fade_out_secs - 1.8).abs() < 1e-6);
        assert!((placements[1].timeline_start_secs - 2.2).abs() < 1e-6);
        assert!((placements[1].fade_in_secs - 1.8).abs() < 1e-6);
        assert!((placements[1].fade_out_secs - 1.0).abs() < 1e-6);
    }

    #[test]
    fn compute_audio_mix_plan_generates_ramps_gap_bridging_segments_and_markers() {
        // Clip c1 (0..12s on timeline): speech at [2.0, 3.0] and [4.2, 5.0] (bridged),
        // plus separate speech at [9.0, 10.0].
        let c1 = make_clip(
            "c1",
            12.0,
            true,
            vec![
                make_window(2.0, 3.0, Some(-18.0), true),
                make_window(4.2, 5.0, Some(-18.0), true),
                make_window(9.0, 10.0, Some(-18.0), true),
            ],
            Some(-18.0),
        );

        let entry = make_entry("c1", 0, 300, 0, true);
        let plan = make_plan(vec![entry], 300);
        let tracks = [make_music_track("bgm", 20.0, -4.0)];
        let rules = MusicRules {
            enabled: true,
            ducking_enabled: true,
            duck_db: -18.0,
            duck_lead_in_secs: 0.3,
            duck_hold_out_secs: 0.5,
            duck_ramp_secs: 0.3,
            gap_bridge_secs: 1.5,
            ..Default::default()
        };

        let mix = compute_audio_mix_plan(&plan, &[c1], &tracks, &rules);

        assert_eq!(mix.music_placements.len(), 1);
        assert!((mix.music_placements[0].duration_secs - 12.0).abs() < 1e-6);

        // Expanded: [1.7, 3.5] and [3.9, 5.5] -> gap 0.4 <= 1.5 -> bridged to [1.7, 5.5].
        // Second region: [8.7, 10.5] (gap 3.2 > 1.5 -> stays separate).
        assert_eq!(mix.ducking_segments.len(), 5);
        assert!(!mix.ducking_segments[0].is_ducked);
        assert!((mix.ducking_segments[0].start_secs - 0.0).abs() < 1e-6);
        assert!((mix.ducking_segments[0].end_secs - 1.7).abs() < 1e-6);

        assert!(mix.ducking_segments[1].is_ducked);
        assert!((mix.ducking_segments[1].start_secs - 1.7).abs() < 1e-6);
        assert!((mix.ducking_segments[1].end_secs - 5.5).abs() < 1e-6);
        assert!((mix.ducking_segments[1].gain_db - (-18.0)).abs() < 1e-6);

        assert!(!mix.ducking_segments[2].is_ducked);
        assert!((mix.ducking_segments[2].start_secs - 5.5).abs() < 1e-6);
        assert!((mix.ducking_segments[2].end_secs - 8.7).abs() < 1e-6);

        assert!(mix.ducking_segments[3].is_ducked);
        assert!((mix.ducking_segments[3].start_secs - 8.7).abs() < 1e-6);
        assert!((mix.ducking_segments[3].end_secs - 10.5).abs() < 1e-6);

        assert!(!mix.ducking_segments[4].is_ducked);
        assert!((mix.ducking_segments[4].start_secs - 10.5).abs() < 1e-6);
        assert!((mix.ducking_segments[4].end_secs - 12.0).abs() < 1e-6);

        // Keyframes: sorted, deduplicated, 0.3s ramps at 1.7..2.0, 5.2..5.5, 8.7..9.0, 10.2..10.5.
        assert_eq!(mix.ducking_keyframes.len(), 10);
        for pair in mix.ducking_keyframes.windows(2) {
            assert!(pair[1].time_secs > pair[0].time_secs);
        }
        assert!((mix.ducking_keyframes[0].time_secs - 0.0).abs() < 1e-6);
        assert!((mix.ducking_keyframes[1].time_secs - 1.7).abs() < 1e-6);
        assert!((mix.ducking_keyframes[1].gain_db - 0.0).abs() < 1e-6);
        assert!((mix.ducking_keyframes[2].time_secs - 2.0).abs() < 1e-6);
        assert!((mix.ducking_keyframes[2].gain_db - (-18.0)).abs() < 1e-6);
        assert!((mix.ducking_keyframes[3].time_secs - 5.2).abs() < 1e-6);
        assert!((mix.ducking_keyframes[3].gain_db - (-18.0)).abs() < 1e-6);
        assert!((mix.ducking_keyframes[4].time_secs - 5.5).abs() < 1e-6);
        assert!((mix.ducking_keyframes[4].gain_db - 0.0).abs() < 1e-6);

        // German markers at start and end of each duck region.
        assert_eq!(mix.duck_markers.len(), 4);
        assert_eq!(mix.duck_markers[0].label, "Ducking Start (-18 dB)");
        assert!(mix.duck_markers[0].is_duck_start);
        assert!((mix.duck_markers[0].time_secs - 1.7).abs() < 1e-6);
        assert_eq!(mix.duck_markers[1].label, "Ducking Ende (0 dB)");
        assert!(!mix.duck_markers[1].is_duck_start);
        assert!((mix.duck_markers[1].time_secs - 5.5).abs() < 1e-6);
    }

    #[test]
    fn compute_audio_mix_plan_falls_back_to_speech_protected_entry() {
        let mut c1 = make_clip("c1", 4.0, true, Vec::new(), Some(-20.0));
        c1.analysis = None;

        let entry = make_entry("c1", 0, 100, 0, true);
        let plan = make_plan(vec![entry], 100);
        let rules = MusicRules {
            enabled: true,
            ducking_enabled: true,
            duck_db: -15.0,
            duck_lead_in_secs: 0.2,
            duck_hold_out_secs: 0.2,
            duck_ramp_secs: 0.2,
            ..Default::default()
        };

        let mix = compute_audio_mix_plan(&plan, &[c1], &[], &rules);

        assert_eq!(mix.ducking_segments.len(), 1);
        assert!(mix.ducking_segments[0].is_ducked);
        assert!((mix.ducking_segments[0].start_secs - 0.0).abs() < 1e-6);
        assert!((mix.ducking_segments[0].end_secs - 4.0).abs() < 1e-6);
        assert_eq!(mix.duck_markers.len(), 2);
        assert_eq!(mix.duck_markers[0].label, "Ducking Start (-15 dB)");
        assert_eq!(mix.duck_markers[1].label, "Ducking Ende (0 dB)");
    }
}
