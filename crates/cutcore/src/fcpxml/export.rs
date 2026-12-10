//! FCPXML 1.9 / 1.10 / 1.11 exporter and passthrough cut-plan builder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use quick_xml::events::{BytesEnd, BytesStart, Event};
use quick_xml::Writer;

use crate::error::{CutError, Result};
use crate::models::{Clip, ClipDecision, CutEntry, CutPlan, TimelineSettings};
use crate::project_store::atomic_write;
use crate::time::{frame_duration, is_drop_frame, parse_smpte_timecode, RationalTime};
use crate::url_codec::path_to_file_url;

/// Fallback clip duration in seconds when neither `source_bounds` nor `metadata` is available.
const FALLBACK_CLIP_DURATION_SECS: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FormatKey {
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
}

#[derive(Debug, Clone)]
struct FormatResource {
    id: String,
    key: FormatKey,
    name: String,
    frame_duration: String,
    color_space: &'static str,
}

#[derive(Debug, Clone)]
struct AssetResource {
    id: String,
    name: String,
    src_url: String,
    format_id: String,
    start: RationalTime,
    start_str: String,
    duration: String,
    tc_format: &'static str,
    has_audio: bool,
    audio_channels: u8,
    audio_rate: u32,
}

/// Builds a sequential, frame-snapped passthrough [`CutPlan`] from all non-rejected clips.
///
/// Uses each clip's `source_bounds` if valid and non-empty, otherwise `metadata.duration_secs`,
/// falling back to 5.0 seconds if neither is available. Rejected clips are recorded in
/// [`CutPlan::excluded_clip_ids`].
pub fn build_passthrough_cut_plan(
    clips: &[Clip],
    timeline: &TimelineSettings,
    seed: u64,
) -> CutPlan {
    let fps_num = if timeline.fps_num == 0 {
        25
    } else {
        timeline.fps_num
    };
    let fps_den = if timeline.fps_den == 0 {
        1
    } else {
        timeline.fps_den
    };

    let mut entries = Vec::new();
    let mut excluded_clip_ids = Vec::new();
    let mut running_offset = RationalTime::zero();
    let one_frame = frame_duration(fps_num, fps_den);

    for clip in clips {
        if clip.decision == ClipDecision::Rejected {
            excluded_clip_ids.push(clip.id.clone());
            continue;
        }

        let (start_secs, dur_secs) = match clip.source_bounds {
            Some(bounds) if bounds.is_valid() && bounds.duration_secs() > 0.0 => {
                (bounds.start_secs, bounds.duration_secs())
            }
            _ => match clip.metadata.as_ref() {
                Some(meta) if meta.duration_secs.is_finite() && meta.duration_secs > 0.0 => {
                    (0.0, meta.duration_secs)
                }
                _ => (0.0, FALLBACK_CLIP_DURATION_SECS),
            },
        };

        let in_point = RationalTime::from_seconds_snapped(start_secs, fps_num, fps_den)
            .unwrap_or_else(|_| RationalTime::zero());
        let mut duration =
            RationalTime::from_seconds_snapped(dur_secs, fps_num, fps_den).unwrap_or(one_frame);
        if duration.num <= 0 {
            duration = one_frame;
        }

        let entry_offset = running_offset;
        if let Ok(next_offset) = running_offset.add(duration) {
            running_offset = next_offset;
        }

        entries.push(CutEntry {
            clip_id: clip.id.clone(),
            source_path: clip.source_path.clone(),
            in_point,
            duration,
            timeline_offset: entry_offset,
            gain_db: None,
            speech_protected: false,
            end_click_trimmed: false,
            locked: false,
            j_cut_frames: None,
            l_cut_frames: None,
            audio_fade_in_frames: 0,
            audio_fade_out_frames: 0,
            skip_or_move_reason: None,
        });
    }

    CutPlan {
        created_at: Utc::now(),
        seed,
        timeline: timeline.clone(),
        total_duration: running_offset,
        entries,
        excluded_clip_ids,
        skipped_clip_reasons: std::collections::BTreeMap::new(),
    }
}

/// Generates a DaVinci Resolve compatible FCPXML document (`1.9`, `1.10`, or `1.11`) as a UTF-8 string.
///
/// - Deduplicates `<format>` resources (creating distinct formats for mixed-fps or portrait sources).
/// - Uses `<asset src="..."/>` for FCPXML `1.9` and nested `<media-rep kind="original-media" src="..."/>` for `1.10`/`1.11`.
/// - Accumulates exact rational timeline offsets without floating-point drift.
/// - Emits `<adjust-volume amount="±X.XdB"/>` when `entry.gain_db` has magnitude `>= 0.05` dB.
/// - Never emits forced transform/crop elements for portrait clips.
pub fn export_fcpxml(
    project_name: &str,
    timeline: &TimelineSettings,
    plan: &CutPlan,
    clips: &[Clip],
) -> Result<String> {
    let version = timeline.fcpxml_version.trim();
    if !matches!(version, "1.9" | "1.10" | "1.11") {
        return Err(CutError::FcpxmlExport(format!(
            "Unsupported FCPXML version '{version}' (supported: 1.9, 1.10, 1.11)"
        )));
    }

    if timeline.fps_num == 0 || timeline.fps_den == 0 {
        return Err(CutError::FcpxmlExport(format!(
            "Invalid timeline frame rate {}/{}",
            timeline.fps_num, timeline.fps_den
        )));
    }
    if timeline.width == 0 || timeline.height == 0 {
        return Err(CutError::FcpxmlExport(format!(
            "Invalid timeline dimensions {}x{}",
            timeline.width, timeline.height
        )));
    }

    let safe_project_name = if project_name.trim().is_empty() {
        "Leonardo PreCut"
    } else {
        project_name.trim()
    };

    // Index clips by id and by path for fast metadata lookup.
    let mut clips_by_id: HashMap<&str, &Clip> = HashMap::with_capacity(clips.len());
    let mut clips_by_path: HashMap<&Path, &Clip> = HashMap::with_capacity(clips.len());
    for clip in clips {
        clips_by_id.insert(clip.id.as_str(), clip);
        clips_by_path.insert(clip.source_path.as_path(), clip);
    }

    let mut next_res_id: usize = 1;
    let mut formats: Vec<FormatResource> = Vec::new();
    let mut format_ids: HashMap<FormatKey, String> = HashMap::new();

    // r1 is always the timeline sequence format.
    let seq_format_key = FormatKey {
        width: timeline.width,
        height: timeline.height,
        fps_num: timeline.fps_num,
        fps_den: timeline.fps_den,
    };
    let seq_format_id = register_format(
        &mut formats,
        &mut format_ids,
        &mut next_res_id,
        seq_format_key,
    );

    // Collect distinct formats and assets referenced by the cut plan.
    let mut assets: Vec<AssetResource> = Vec::new();
    let mut asset_index_by_path: HashMap<PathBuf, usize> = HashMap::new();

    for entry in &plan.entries {
        if asset_index_by_path.contains_key(&entry.source_path) {
            continue;
        }

        let clip_opt = clips_by_id
            .get(entry.clip_id.as_str())
            .copied()
            .or_else(|| clips_by_path.get(entry.source_path.as_path()).copied());

        let (
            clip_format_key,
            asset_start,
            asset_tc_format,
            asset_duration,
            has_audio,
            audio_channels,
            audio_rate,
        ) = if let Some(meta) = clip_opt.and_then(|c| c.metadata.as_ref()) {
            let (eff_w, eff_h) = effective_dimensions(meta.width, meta.height, meta.rotation);
            let width = if eff_w > 0 { eff_w } else { timeline.width };
            let height = if eff_h > 0 { eff_h } else { timeline.height };
            let fps_num = if meta.fps_num > 0 {
                meta.fps_num
            } else {
                timeline.fps_num
            };
            let fps_den = if meta.fps_den > 0 {
                meta.fps_den
            } else {
                timeline.fps_den
            };
            let (tc_fps_num, tc_fps_den) = match (meta.timecode_fps_num, meta.timecode_fps_den) {
                (Some(n), Some(d)) if n > 0 && d > 0 => (n, d),
                _ => (fps_num, fps_den),
            };
            let (start_tc, tc_fmt) = meta
                .timecode
                .as_deref()
                .and_then(|tc| parse_smpte_timecode(tc, tc_fps_num, tc_fps_den))
                .map(|(rt, is_df)| (rt, if is_df { "DF" } else { "NDF" }))
                .unwrap_or_else(|| {
                    (
                        RationalTime::zero(),
                        if is_drop_frame(fps_num, fps_den) {
                            "DF"
                        } else {
                            "NDF"
                        },
                    )
                });
            let dur = if meta.duration_secs.is_finite() && meta.duration_secs > 0.0 {
                RationalTime::from_seconds_snapped(meta.duration_secs, fps_num, fps_den)
                    .unwrap_or_else(|_| RationalTime::zero())
                    .to_fcpxml_string()
            } else {
                "0s".to_string()
            };
            (
                FormatKey {
                    width,
                    height,
                    fps_num,
                    fps_den,
                },
                start_tc,
                tc_fmt,
                dur,
                meta.has_audio,
                meta.audio_channels.unwrap_or(2),
                meta.audio_sample_rate.unwrap_or(48_000),
            )
        } else {
            let tc_fmt = if is_drop_frame(seq_format_key.fps_num, seq_format_key.fps_den) {
                "DF"
            } else {
                "NDF"
            };
            (
                seq_format_key,
                RationalTime::zero(),
                tc_fmt,
                "0s".to_string(),
                false,
                2,
                48_000,
            )
        };

        let format_id = register_format(
            &mut formats,
            &mut format_ids,
            &mut next_res_id,
            clip_format_key,
        );
        let asset_id = format!("r{next_res_id}");
        next_res_id += 1;

        let src_url = path_to_file_url(&entry.source_path)?;
        let clip_name = clip_display_name(&entry.source_path);
        let start_str = asset_start.to_fcpxml_string();

        let idx = assets.len();
        assets.push(AssetResource {
            id: asset_id,
            name: clip_name,
            src_url,
            format_id,
            start: asset_start,
            start_str,
            duration: asset_duration,
            tc_format: asset_tc_format,
            has_audio,
            audio_channels,
            audio_rate,
        });
        asset_index_by_path.insert(entry.source_path.clone(), idx);
    }

    // Precompute exact rational timeline offsets and total sequence duration.
    let mut entry_offsets: Vec<RationalTime> = Vec::with_capacity(plan.entries.len());
    let mut running_offset = RationalTime::zero();
    for entry in &plan.entries {
        if entry.duration.den == 0 || entry.in_point.den == 0 {
            return Err(CutError::FcpxmlExport(format!(
                "Cut entry '{}' has an invalid zero timebase denominator",
                entry.clip_id
            )));
        }
        entry_offsets.push(running_offset);
        running_offset = running_offset.add(entry.duration)?;
    }

    let total_duration_str = running_offset.to_fcpxml_string();
    let tc_format = if is_drop_frame(timeline.fps_num, timeline.fps_den) {
        "DF"
    } else {
        "NDF"
    };

    // Build XML body using quick-xml Writer with 4-space indentation.
    let mut writer = Writer::new_with_indent(Vec::new(), b' ', 4);

    let mut fcpxml_tag = BytesStart::new("fcpxml");
    fcpxml_tag.push_attribute(("version", version));
    write_event(&mut writer, Event::Start(fcpxml_tag))?;

    // <resources>
    write_event(&mut writer, Event::Start(BytesStart::new("resources")))?;

    for fmt in &formats {
        let mut elem = BytesStart::new("format");
        let w = fmt.key.width.to_string();
        let h = fmt.key.height.to_string();
        elem.push_attribute(("id", fmt.id.as_str()));
        elem.push_attribute(("name", fmt.name.as_str()));
        elem.push_attribute(("frameDuration", fmt.frame_duration.as_str()));
        elem.push_attribute(("width", w.as_str()));
        elem.push_attribute(("height", h.as_str()));
        elem.push_attribute(("colorSpace", fmt.color_space));
        write_event(&mut writer, Event::Empty(elem))?;
    }

    for asset in &assets {
        let mut elem = BytesStart::new("asset");
        elem.push_attribute(("id", asset.id.as_str()));
        elem.push_attribute(("name", asset.name.as_str()));
        elem.push_attribute(("start", asset.start_str.as_str()));
        elem.push_attribute(("duration", asset.duration.as_str()));
        elem.push_attribute(("hasVideo", "1"));
        elem.push_attribute(("videoSources", "1"));
        elem.push_attribute(("format", asset.format_id.as_str()));

        let channels_str = asset.audio_channels.to_string();
        let rate_str = asset.audio_rate.to_string();
        if asset.has_audio {
            elem.push_attribute(("hasAudio", "1"));
            elem.push_attribute(("audioSources", "1"));
            elem.push_attribute(("audioChannels", channels_str.as_str()));
            elem.push_attribute(("audioRate", rate_str.as_str()));
        }

        write_event(&mut writer, Event::Start(elem))?;
        let mut media_rep = BytesStart::new("media-rep");
        media_rep.push_attribute(("kind", "original-media"));
        media_rep.push_attribute(("src", asset.src_url.as_str()));
        write_event(&mut writer, Event::Empty(media_rep))?;
        write_event(&mut writer, Event::End(BytesEnd::new("asset")))?;
    }

    write_event(&mut writer, Event::End(BytesEnd::new("resources")))?;

    // <library><event><project><sequence><spine>
    write_event(&mut writer, Event::Start(BytesStart::new("library")))?;

    let mut event_tag = BytesStart::new("event");
    event_tag.push_attribute(("name", safe_project_name));
    write_event(&mut writer, Event::Start(event_tag))?;

    let mut project_tag = BytesStart::new("project");
    project_tag.push_attribute(("name", safe_project_name));
    write_event(&mut writer, Event::Start(project_tag))?;

    let mut seq_tag = BytesStart::new("sequence");
    seq_tag.push_attribute(("format", seq_format_id.as_str()));
    seq_tag.push_attribute(("duration", total_duration_str.as_str()));
    seq_tag.push_attribute(("tcStart", "0s"));
    seq_tag.push_attribute(("tcFormat", tc_format));
    write_event(&mut writer, Event::Start(seq_tag))?;

    write_event(&mut writer, Event::Start(BytesStart::new("spine")))?;

    for (entry, offset) in plan.entries.iter().zip(entry_offsets.iter()) {
        let Some(&asset_idx) = asset_index_by_path.get(&entry.source_path) else {
            return Err(CutError::FcpxmlExport(format!(
                "Internal error: missing asset ID for '{}'",
                entry.source_path.display()
            )));
        };
        let asset = &assets[asset_idx];

        let clip_name = clip_display_name(&entry.source_path);
        let offset_str = offset.to_fcpxml_string();
        let clip_start = asset.start.add(entry.in_point)?;
        let start_str = clip_start.to_fcpxml_string();
        let duration_str = entry.duration.to_fcpxml_string();

        let mut clip_tag = BytesStart::new("asset-clip");
        clip_tag.push_attribute(("name", clip_name.as_str()));
        clip_tag.push_attribute(("ref", asset.id.as_str()));
        clip_tag.push_attribute(("offset", offset_str.as_str()));
        clip_tag.push_attribute(("start", start_str.as_str()));
        clip_tag.push_attribute(("duration", duration_str.as_str()));
        clip_tag.push_attribute(("format", asset.format_id.as_str()));
        clip_tag.push_attribute(("tcFormat", asset.tc_format));
        clip_tag.push_attribute(("enabled", "1"));

        let volume_db = entry
            .gain_db
            .filter(|db| db.is_finite() && db.abs() >= 0.05);

        if let Some(db) = volume_db {
            write_event(&mut writer, Event::Start(clip_tag))?;
            let amount = format!("{db:+.1}dB");
            let mut vol_tag = BytesStart::new("adjust-volume");
            vol_tag.push_attribute(("amount", amount.as_str()));
            write_event(&mut writer, Event::Empty(vol_tag))?;
            write_event(&mut writer, Event::End(BytesEnd::new("asset-clip")))?;
        } else {
            write_event(&mut writer, Event::Empty(clip_tag))?;
        }
    }

    write_event(&mut writer, Event::End(BytesEnd::new("spine")))?;
    write_event(&mut writer, Event::End(BytesEnd::new("sequence")))?;
    write_event(&mut writer, Event::End(BytesEnd::new("project")))?;
    write_event(&mut writer, Event::End(BytesEnd::new("event")))?;
    write_event(&mut writer, Event::End(BytesEnd::new("library")))?;
    write_event(&mut writer, Event::End(BytesEnd::new("fcpxml")))?;

    let body_bytes = writer.into_inner();
    let body = String::from_utf8(body_bytes).map_err(|err| {
        CutError::FcpxmlExport(format!("Generated FCPXML is not valid UTF-8: {err}"))
    })?;

    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE fcpxml>\n{body}\n"
    ))
}

/// Atomically exports an FCPXML document to `output_path`.
pub fn export_fcpxml_to_file(
    output_path: &Path,
    project_name: &str,
    timeline: &TimelineSettings,
    plan: &CutPlan,
    clips: &[Clip],
) -> Result<()> {
    let xml = export_fcpxml(project_name, timeline, plan, clips)?;
    atomic_write(output_path, xml.as_bytes())?;
    tracing::info!(
        path = %output_path.display(),
        entries = plan.entries.len(),
        version = %timeline.fcpxml_version,
        "Exported FCPXML file"
    );
    Ok(())
}

fn write_event(writer: &mut Writer<Vec<u8>>, event: Event<'_>) -> Result<()> {
    writer
        .write_event(event)
        .map_err(|err| CutError::FcpxmlExport(format!("XML writer error: {err}")))
}

fn register_format(
    formats: &mut Vec<FormatResource>,
    format_ids: &mut HashMap<FormatKey, String>,
    next_res_id: &mut usize,
    key: FormatKey,
) -> String {
    if let Some(existing) = format_ids.get(&key) {
        return existing.clone();
    }

    let id = format!("r{}", *next_res_id);
    *next_res_id += 1;

    let resource = FormatResource {
        id: id.clone(),
        key,
        name: build_format_name(key),
        frame_duration: frame_duration(key.fps_num, key.fps_den).to_fcpxml_string(),
        color_space: "1-1-1 (Rec. 709)",
    };

    formats.push(resource);
    format_ids.insert(key, id.clone());
    id
}

fn build_format_name(key: FormatKey) -> String {
    let fps_suffix = match (key.fps_num, key.fps_den) {
        (24_000, 1001) => "2398".to_string(),
        (30_000, 1001) => "2997".to_string(),
        (60_000, 1001) => "5994".to_string(),
        (n, d) if d > 0 && n % d == 0 => (n / d).to_string(),
        (n, d) if d > 0 => format!("{:.2}", f64::from(n) / f64::from(d)).replace('.', ""),
        _ => "25".to_string(),
    };

    match (key.width, key.height) {
        (1920, 1080) => format!("FFVideoFormat1080p{fps_suffix}"),
        (1280, 720) => format!("FFVideoFormat720p{fps_suffix}"),
        (w, h) => format!("FFVideoFormat{w}x{h}p{fps_suffix}"),
    }
}

fn effective_dimensions(width: u32, height: u32, rotation: i32) -> (u32, u32) {
    let normalized = rotation.rem_euclid(360);
    if normalized == 90 || normalized == 270 {
        (height, width)
    } else {
        (width, height)
    }
}

fn clip_display_name(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let file_name = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = match file_name.rsplit_once('.') {
        Some((before, _)) if !before.is_empty() => before,
        _ => file_name,
    };
    if stem.is_empty() {
        "clip".to_string()
    } else {
        stem.to_string()
    }
}
