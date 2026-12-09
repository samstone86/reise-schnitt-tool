//! Multi-camera clock offset calculation, camera grouping, and timezone-shift suggestions.
//!
//! All timestamp corrections are non-destructive: original `MediaMetadata::creation_time`
//! values are never mutated. Effective timestamps are computed on demand from the project's
//! [`CameraOffset`] list.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::models::{CameraOffset, Clip};

/// Fallback camera key used when a clip has no `camera_model` metadata or only whitespace.
pub const UNKNOWN_CAMERA_KEY: &str = "Unbekannte Kamera";

/// Seconds in one hour, used for full-hour timezone shift detection.
const SECS_PER_HOUR: i64 = 3_600;

/// Maximum deviation (±20 minutes) from an exact full-hour difference to suggest a timezone offset.
const FULL_HOUR_TOLERANCE_SECS: i64 = 1_200;

/// Maximum supported full-hour timezone offset in either direction (`-14..=14` hours).
const MAX_TIMEZONE_OFFSET_HOURS: i64 = 14;

/// Summary of all clips belonging to a single normalized camera model within a project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CameraGroupSummary {
    /// Normalized camera identifier (`camera_model` trimmed, or [`UNKNOWN_CAMERA_KEY`]).
    pub camera_key: String,
    /// Total number of clips assigned to this camera group.
    pub clip_count: usize,
    /// Earliest original (unshifted) UTC `creation_time` among clips in this group.
    pub earliest_utc: Option<DateTime<Utc>>,
    /// Latest original (unshifted) UTC `creation_time` among clips in this group.
    pub latest_utc: Option<DateTime<Utc>>,
    /// Currently configured clock offset in seconds for this camera group.
    pub current_offset_secs: i64,
    /// Suggested full-hour timezone offset in seconds relative to the reference camera, if any.
    pub suggested_offset_secs: Option<i64>,
}

/// Normalizes an optional camera model string into a stable camera group key.
///
/// Trims leading and trailing whitespace and falls back to [`UNKNOWN_CAMERA_KEY`]
/// when the input is `None` or empty after trimming.
pub fn normalize_camera_key(camera_model: Option<&str>) -> String {
    match camera_model.map(str::trim).filter(|s| !s.is_empty()) {
        Some(model) => model.to_string(),
        None => UNKNOWN_CAMERA_KEY.to_string(),
    }
}

/// Looks up the configured clock offset in seconds for a camera model.
///
/// Matches using [`normalize_camera_key`] on both the queried model and stored offset entries,
/// returning `0` when no entry matches.
pub fn lookup_camera_offset_secs(camera_model: Option<&str>, offsets: &[CameraOffset]) -> i64 {
    let target_key = normalize_camera_key(camera_model);
    offsets
        .iter()
        .find(|entry| normalize_camera_key(Some(entry.camera_key.as_str())) == target_key)
        .map_or(0, |entry| entry.offset_secs)
}

/// Computes a clip's effective UTC timestamp in milliseconds after applying its camera offset.
///
/// Does not mutate `clip.metadata.creation_time`. Returns `None` if the clip has no metadata
/// or no `creation_time`.
pub fn effective_clip_timestamp_millis(clip: &Clip, offsets: &[CameraOffset]) -> Option<i64> {
    let meta = clip.metadata.as_ref()?;
    let creation_time = meta.creation_time?;
    let offset_secs = lookup_camera_offset_secs(meta.camera_model.as_deref(), offsets);
    let offset_millis = offset_secs.saturating_mul(1_000);
    Some(
        creation_time
            .timestamp_millis()
            .saturating_add(offset_millis),
    )
}

/// Computes the clock offset in seconds required for `target_clip` to align with `reference_clip`.
///
/// Returns `(ref_time_secs + existing_ref_offset_secs) - target_time_secs` rounded to the nearest
/// whole second so that applying the returned offset to `target_clip`'s camera aligns it with
/// `reference_clip`'s already-corrected timestamp. Returns `None` if either clip lacks a
/// `creation_time`.
pub fn compute_pair_offset_secs(
    reference_clip: &Clip,
    target_clip: &Clip,
    existing_ref_offset_secs: i64,
) -> Option<i64> {
    let ref_ts = reference_clip.metadata.as_ref()?.creation_time?;
    let target_ts = target_clip.metadata.as_ref()?.creation_time?;
    let ref_ms = i128::from(ref_ts.timestamp_millis());
    let target_ms = i128::from(target_ts.timestamp_millis());
    let ref_offset_ms = i128::from(existing_ref_offset_secs) * 1_000;
    let diff_ms = ref_ms + ref_offset_ms - target_ms;

    let rounded_secs = if diff_ms >= 0 {
        (diff_ms + 500) / 1_000
    } else {
        (diff_ms - 500) / 1_000
    };

    i64::try_from(rounded_secs).ok()
}

/// Internal accumulator used while grouping clips by normalized camera key.
struct GroupAccumulator {
    clip_count: usize,
    timed_clip_count: usize,
    earliest_utc: Option<DateTime<Utc>>,
    latest_utc: Option<DateTime<Utc>>,
}

/// Groups clips by normalized camera model, computes original UTC time spans, and detects
/// probable full-hour timezone offsets relative to the primary reference camera.
///
/// The reference camera is the group with the highest number of clips having a valid
/// `creation_time` (tie-breaking by `camera_key` ascending). Results are sorted by `clip_count`
/// descending, then `camera_key` ascending.
pub fn summarize_cameras(clips: &[Clip], offsets: &[CameraOffset]) -> Vec<CameraGroupSummary> {
    let mut groups: BTreeMap<String, GroupAccumulator> = BTreeMap::new();

    for clip in clips {
        let camera_model = clip
            .metadata
            .as_ref()
            .and_then(|m| m.camera_model.as_deref());
        let camera_key = normalize_camera_key(camera_model);
        let creation_time = clip.metadata.as_ref().and_then(|meta| meta.creation_time);

        let entry = groups.entry(camera_key).or_insert(GroupAccumulator {
            clip_count: 0,
            timed_clip_count: 0,
            earliest_utc: None,
            latest_utc: None,
        });
        entry.clip_count += 1;

        if let Some(ts) = creation_time {
            entry.timed_clip_count += 1;
            entry.earliest_utc = Some(match entry.earliest_utc {
                Some(prev) => prev.min(ts),
                None => ts,
            });
            entry.latest_utc = Some(match entry.latest_utc {
                Some(prev) => prev.max(ts),
                None => ts,
            });
        }
    }

    // Select reference camera: highest timed_clip_count (> 0), tie-breaking by camera_key asc.
    // BTreeMap iteration is already ordered by camera_key ascending.
    let mut reference_key: Option<&str> = None;
    let mut best_timed_count: usize = 0;
    for (key, acc) in &groups {
        if acc.timed_clip_count > best_timed_count {
            best_timed_count = acc.timed_clip_count;
            reference_key = Some(key.as_str());
        }
    }

    let ref_effective_mid_secs: Option<i128> = reference_key.and_then(|ref_key| {
        let ref_acc = groups.get(ref_key)?;
        let earliest = ref_acc.earliest_utc?;
        let latest = ref_acc.latest_utc?;
        let ref_offset_secs = lookup_camera_offset_secs(Some(ref_key), offsets);
        Some(midpoint_unix_secs(earliest, latest) + i128::from(ref_offset_secs))
    });

    let mut summaries: Vec<CameraGroupSummary> = groups
        .iter()
        .map(|(camera_key, acc)| {
            let current_offset_secs = lookup_camera_offset_secs(Some(camera_key.as_str()), offsets);
            let is_reference = reference_key == Some(camera_key.as_str());

            let suggested_offset_secs = if is_reference {
                None
            } else {
                match (ref_effective_mid_secs, acc.earliest_utc, acc.latest_utc) {
                    (Some(ref_mid), Some(earliest), Some(latest)) => {
                        let group_mid = midpoint_unix_secs(earliest, latest);
                        suggest_full_hour_offset(ref_mid - group_mid, current_offset_secs)
                    }
                    _ => None,
                }
            };

            CameraGroupSummary {
                camera_key: camera_key.clone(),
                clip_count: acc.clip_count,
                earliest_utc: acc.earliest_utc,
                latest_utc: acc.latest_utc,
                current_offset_secs,
                suggested_offset_secs,
            }
        })
        .collect();

    summaries.sort_by(|a, b| {
        b.clip_count
            .cmp(&a.clip_count)
            .then_with(|| a.camera_key.cmp(&b.camera_key))
    });

    summaries
}

/// Computes the integer midpoint in Unix seconds between two UTC timestamps without overflow.
fn midpoint_unix_secs(earliest: DateTime<Utc>, latest: DateTime<Utc>) -> i128 {
    (i128::from(earliest.timestamp()) + i128::from(latest.timestamp())) / 2
}

/// Returns a suggested full-hour offset in seconds if `diff_secs` is within ±20 minutes of a
/// non-zero integer hour in `-14..=14`, differs from `current_offset_secs`, and the camera is not
/// already aligned within ±20 minutes under `current_offset_secs`.
fn suggest_full_hour_offset(diff_secs: i128, current_offset_secs: i64) -> Option<i64> {
    let tolerance = i128::from(FULL_HOUR_TOLERANCE_SECS);
    if (diff_secs - i128::from(current_offset_secs)).abs() <= tolerance {
        return None;
    }

    let hour_secs = i128::from(SECS_PER_HOUR);
    let nearest_hour = if diff_secs >= 0 {
        (diff_secs + hour_secs / 2) / hour_secs
    } else {
        (diff_secs - hour_secs / 2) / hour_secs
    };

    let max_hours = i128::from(MAX_TIMEZONE_OFFSET_HOURS);
    if nearest_hour == 0 || !(-max_hours..=max_hours).contains(&nearest_hour) {
        return None;
    }

    let snapped_secs = nearest_hour * hour_secs;
    if (diff_secs - snapped_secs).abs() > tolerance {
        return None;
    }

    let suggested = i64::try_from(snapped_secs).ok()?;
    if suggested == current_offset_secs {
        None
    } else {
        Some(suggested)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::TimeZone;

    use super::*;
    use crate::models::{ClipDecision, MediaMetadata, Orientation};

    fn utc_secs(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0)
            .single()
            .expect("valid UTC timestamp")
    }

    fn utc_millis(millis: i64) -> DateTime<Utc> {
        Utc.timestamp_millis_opt(millis)
            .single()
            .expect("valid UTC millis timestamp")
    }

    fn make_camera_clip(
        id: &str,
        camera_model: Option<&str>,
        creation_time: Option<DateTime<Utc>>,
    ) -> Clip {
        Clip {
            id: id.to_string(),
            source_path: PathBuf::from(format!("C:/footage/{id}.mp4")),
            file_size: 1024,
            modified_unix_secs: 1_700_000_000,
            metadata: Some(MediaMetadata {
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
                creation_time,
                camera_model: camera_model.map(str::to_string),
                gps: None,
                timecode: None,
                timecode_fps_num: None,
                timecode_fps_den: None,
                probe_version: 0,
            }),
            thumbnails: Vec::new(),
            analysis: None,
            decision: ClipDecision::Keep,
            user_overridden: false,
            rejection_reasons: Vec::new(),
            timeline_index: None,
            source_bounds: None,
            probe_error: None,
        }
    }

    #[test]
    fn normalize_camera_key_trims_and_falls_back_to_unknown() {
        assert_eq!(normalize_camera_key(None), UNKNOWN_CAMERA_KEY);
        assert_eq!(normalize_camera_key(Some("")), UNKNOWN_CAMERA_KEY);
        assert_eq!(normalize_camera_key(Some("   \t\n  ")), UNKNOWN_CAMERA_KEY);
        assert_eq!(
            normalize_camera_key(Some("  Apple iPhone 15 Pro  ")),
            "Apple iPhone 15 Pro"
        );
    }

    #[test]
    fn lookup_and_effective_timestamp_do_not_mutate_creation_time() {
        let original_time = utc_secs(1_700_000_000);
        let clip = make_camera_clip("d1", Some("  DJI Mini 4 Pro "), Some(original_time));
        let offsets = [CameraOffset {
            camera_key: "DJI Mini 4 Pro".to_string(),
            offset_secs: 7_200,
        }];

        assert_eq!(
            lookup_camera_offset_secs(Some("DJI Mini 4 Pro"), &offsets),
            7_200
        );
        assert_eq!(lookup_camera_offset_secs(Some("Other"), &offsets), 0);

        let effective = effective_clip_timestamp_millis(&clip, &offsets);
        assert_eq!(effective, Some((1_700_000_000 + 7_200) * 1_000));
        assert_eq!(
            clip.metadata.as_ref().and_then(|m| m.creation_time),
            Some(original_time)
        );

        let no_time_clip = make_camera_clip("d2", Some("DJI Mini 4 Pro"), None);
        assert_eq!(
            effective_clip_timestamp_millis(&no_time_clip, &offsets),
            None
        );
    }

    #[test]
    fn summarize_cameras_groups_sorts_and_handles_unknown_camera() {
        let clips = [
            make_camera_clip("p1", Some("iPhone 15"), Some(utc_secs(10_000))),
            make_camera_clip("p2", Some("  iPhone 15 "), Some(utc_secs(10_300))),
            make_camera_clip("p3", Some("iPhone 15"), Some(utc_secs(10_600))),
            make_camera_clip("u1", None, Some(utc_secs(10_100))),
            make_camera_clip("u2", Some("   "), None),
            make_camera_clip("a1", Some("ActionCam"), Some(utc_secs(10_200))),
            make_camera_clip("a2", Some("ActionCam"), Some(utc_secs(10_400))),
        ];

        let summaries = summarize_cameras(&clips, &[]);
        assert_eq!(summaries.len(), 3);

        // Sorted by clip_count desc, then camera_key asc
        assert_eq!(summaries[0].camera_key, "iPhone 15");
        assert_eq!(summaries[0].clip_count, 3);
        assert_eq!(summaries[0].earliest_utc, Some(utc_secs(10_000)));
        assert_eq!(summaries[0].latest_utc, Some(utc_secs(10_600)));
        assert_eq!(summaries[0].suggested_offset_secs, None);

        // ActionCam and Unbekannte Kamera both have 2 clips -> alphabetical tie-break
        assert_eq!(summaries[1].camera_key, "ActionCam");
        assert_eq!(summaries[1].clip_count, 2);
        assert_eq!(summaries[2].camera_key, UNKNOWN_CAMERA_KEY);
        assert_eq!(summaries[2].clip_count, 2);
        assert_eq!(summaries[2].earliest_utc, Some(utc_secs(10_100)));
        assert_eq!(summaries[2].latest_utc, Some(utc_secs(10_100)));
    }

    #[test]
    fn summarize_cameras_suggests_positive_and_negative_full_hour_offsets() {
        // Reference: Phone (3 clips) around 12:00 UTC+2 (recorded as 12:00)
        // Drone: 2 clips around 10:05 UTC (behind by ~1h55m -> within ±20m of +2h -> +7200s)
        // GoPro: 1 clip around 15:10 (ahead by ~3h10m -> within ±20m of -3h -> -10800s)
        // SameHour: 1 clip around 12:10 (within 10m -> 0h -> None)
        // TooFarOff: 1 clip around 09:30 (2h30m behind -> 30m off from 2h/3h -> None)
        let base = 1_700_000_000_i64;
        let clips = [
            make_camera_clip("ph1", Some("iPhone"), Some(utc_secs(base))),
            make_camera_clip("ph2", Some("iPhone"), Some(utc_secs(base + 300))),
            make_camera_clip("ph3", Some("iPhone"), Some(utc_secs(base + 600))), // mid = base + 300
            make_camera_clip("dr1", Some("DJI"), Some(utc_secs(base + 300 - 7_200 + 300))),
            make_camera_clip("dr2", Some("DJI"), Some(utc_secs(base + 300 - 7_200 + 300))),
            make_camera_clip(
                "gp1",
                Some("GoPro"),
                Some(utc_secs(base + 300 + 10_800 + 600)),
            ),
            make_camera_clip("sh1", Some("SameHour"), Some(utc_secs(base + 300 + 600))),
            make_camera_clip("tf1", Some("TooFarOff"), Some(utc_secs(base + 300 - 9_000))),
        ];

        let summaries = summarize_cameras(&clips, &[]);
        let find = |key: &str| {
            summaries
                .iter()
                .find(|s| s.camera_key == key)
                .expect("camera summary present")
        };

        assert_eq!(find("iPhone").suggested_offset_secs, None);
        assert_eq!(find("DJI").suggested_offset_secs, Some(7_200));
        assert_eq!(find("GoPro").suggested_offset_secs, Some(-10_800));
        assert_eq!(find("SameHour").suggested_offset_secs, None);
        assert_eq!(find("TooFarOff").suggested_offset_secs, None);

        // Once +7200s is already configured for DJI, suggestion disappears.
        let applied_offsets = [CameraOffset {
            camera_key: "DJI".to_string(),
            offset_secs: 7_200,
        }];
        let summaries_after = summarize_cameras(&clips, &applied_offsets);
        let dji_after = summaries_after
            .iter()
            .find(|s| s.camera_key == "DJI")
            .expect("DJI present");
        assert_eq!(dji_after.current_offset_secs, 7_200);
        assert_eq!(dji_after.suggested_offset_secs, None);

        // If user fine-tuned DJI to +7205s (residual diff <= 20 min), do not re-suggest +7200s.
        let fine_tuned_offsets = [CameraOffset {
            camera_key: "DJI".to_string(),
            offset_secs: 7_205,
        }];
        let summaries_fine_tuned = summarize_cameras(&clips, &fine_tuned_offsets);
        let dji_fine_tuned = summaries_fine_tuned
            .iter()
            .find(|s| s.camera_key == "DJI")
            .expect("DJI present");
        assert_eq!(dji_fine_tuned.current_offset_secs, 7_205);
        assert_eq!(dji_fine_tuned.suggested_offset_secs, None);
    }

    #[test]
    fn summarize_cameras_accounts_for_reference_camera_offset() {
        let base = 1_700_000_000_i64;
        let clips = [
            make_camera_clip("ref1", Some("RefCam"), Some(utc_secs(base))),
            make_camera_clip("ref2", Some("RefCam"), Some(utc_secs(base + 60))),
            make_camera_clip("other1", Some("OtherCam"), Some(utc_secs(base + 30))),
        ];

        // RefCam already has +3600s offset, so OtherCam needs +3600s to align with RefCam's
        // effective midpoint.
        let offsets = [CameraOffset {
            camera_key: "RefCam".to_string(),
            offset_secs: 3_600,
        }];
        let summaries = summarize_cameras(&clips, &offsets);
        let other = summaries
            .iter()
            .find(|s| s.camera_key == "OtherCam")
            .expect("OtherCam present");
        assert_eq!(other.suggested_offset_secs, Some(3_600));
    }

    #[test]
    fn compute_pair_offset_secs_handles_positive_negative_and_ref_offset() {
        let ref_clip = make_camera_clip("ref", Some("Phone"), Some(utc_secs(10_000)));
        let target_behind = make_camera_clip("t_behind", Some("Drone"), Some(utc_secs(2_800)));
        let target_ahead = make_camera_clip("t_ahead", Some("GoPro"), Some(utc_secs(13_600)));

        // Positive offset: target is 2h behind reference.
        assert_eq!(
            compute_pair_offset_secs(&ref_clip, &target_behind, 0),
            Some(7_200)
        );
        // Negative offset: target is 1h ahead of reference.
        assert_eq!(
            compute_pair_offset_secs(&ref_clip, &target_ahead, 0),
            Some(-3_600)
        );
        // With existing reference offset (+1800s): ref effective = 11800, target = 2800 -> +9000.
        assert_eq!(
            compute_pair_offset_secs(&ref_clip, &target_behind, 1_800),
            Some(9_000)
        );

        // Subsecond rounding to nearest second.
        let ref_sub = make_camera_clip("ref_sub", Some("Phone"), Some(utc_millis(10_000_600)));
        let target_sub = make_camera_clip("t_sub", Some("Drone"), Some(utc_millis(10_000_000)));
        assert_eq!(compute_pair_offset_secs(&ref_sub, &target_sub, 0), Some(1));
        assert_eq!(compute_pair_offset_secs(&target_sub, &ref_sub, 0), Some(-1));

        // Missing creation_time returns None.
        let no_time = make_camera_clip("no_time", Some("Drone"), None);
        assert_eq!(compute_pair_offset_secs(&ref_clip, &no_time, 0), None);
        assert_eq!(compute_pair_offset_secs(&no_time, &target_behind, 0), None);
    }
}
