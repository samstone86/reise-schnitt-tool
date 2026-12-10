//! FCPXML 1.9 / 1.10 / 1.11 exporter and passthrough cut-plan builder.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use quick_xml::events::{BytesEnd, BytesStart, Event};
use quick_xml::Writer;

use crate::error::{CutError, Result};
use crate::models::{
    Clip, ClipDecision, CutEntry, CutPlan, DuckingFallbackMode, ExportOptions, MusicRules,
    MusicTrack, TimelineSettings,
};
use crate::planner::audio_mix::{
    compute_audio_mix_plan, AudioMixPlan, MusicPlacement, VolumeKeyframe,
};
use crate::project_store::atomic_write;
use crate::time::{frame_duration, is_drop_frame, parse_smpte_timecode, RationalTime};
use crate::url_codec::path_to_file_url;

/// Fallback clip duration in seconds when neither `source_bounds` nor `metadata` is available.
const FALLBACK_CLIP_DURATION_SECS: f64 = 5.0;

/// Small floating-point tolerance in seconds for keyframe and segment boundary checks.
const TIME_EPSILON: f64 = 1e-6;

/// Minimum allowed volume adjustment in dB for FCPXML `<adjust-volume>` and keyframes.
const MIN_VOLUME_DB: f32 = -96.0;

/// Maximum allowed volume adjustment in dB for FCPXML `<adjust-volume>` and keyframes.
const MAX_VOLUME_DB: f32 = 24.0;

/// Boundary fade duration in frames applied between adjacent segmented music clips.
const SEGMENT_BOUNDARY_FADE_FRAMES: i64 = 3;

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
    duration_time: Option<RationalTime>,
    tc_format: &'static str,
    has_audio: bool,
    audio_channels: u8,
    audio_rate: u32,
}

#[derive(Debug, Clone)]
struct AudioAssetResource {
    id: String,
    name: String,
    src_url: String,
    duration: String,
    audio_channels: u8,
    audio_rate: u32,
}

struct MusicRenderContext<'a> {
    timeline: &'a TimelineSettings,
    tc_format: &'static str,
    first_clip_start: RationalTime,
    one_frame_str: &'a str,
    music_asset_ids: &'a HashMap<PathBuf, String>,
    mix_plan: &'a AudioMixPlan,
    ducking_active: bool,
    ducking_mode: DuckingFallbackMode,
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
/// - Uses nested `<media-rep kind="original-media" src="..."/>` for Resolve compatibility.
/// - Accumulates exact rational timeline offsets without floating-point drift.
/// - Emits `<adjust-volume amount="±X.XdB"/>` when `entry.gain_db` has magnitude `>= 0.05` dB.
/// - Never emits forced transform/crop elements for portrait clips.
pub fn export_fcpxml(
    project_name: &str,
    timeline: &TimelineSettings,
    plan: &CutPlan,
    clips: &[Clip],
) -> Result<String> {
    let music_rules = MusicRules::default();
    let export_options = ExportOptions {
        include_jl_cuts: false,
        include_music: false,
        include_ducking: false,
        ducking_fallback_mode: DuckingFallbackMode::Keyframes,
    };
    export_fcpxml_v2(
        project_name,
        timeline,
        plan,
        clips,
        &[],
        &music_rules,
        &export_options,
    )
}

/// Generates a DaVinci Resolve compatible V2 FCPXML document (`1.9`, `1.10`, or `1.11`) with
/// optional detached J/L-cut dialogue audio (`lane="-1"`), anti-click fades, background music
/// (`lane="-2"`), and speech-aware ducking (`Keyframes`, `Segmented`, or `MarkersOnly`).
pub fn export_fcpxml_v2(
    project_name: &str,
    timeline: &TimelineSettings,
    plan: &CutPlan,
    clips: &[Clip],
    music_tracks: &[MusicTrack],
    music_rules: &MusicRules,
    export_options: &ExportOptions,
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
            asset_duration_time,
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
            let (dur, dur_rt) = if meta.duration_secs.is_finite() && meta.duration_secs > 0.0 {
                let snapped =
                    RationalTime::from_seconds_snapped(meta.duration_secs, fps_num, fps_den)
                        .unwrap_or_else(|_| RationalTime::zero());
                let opt = if snapped.num > 0 { Some(snapped) } else { None };
                (snapped.to_fcpxml_string(), opt)
            } else {
                ("0s".to_string(), None)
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
                dur_rt,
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
                None,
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
            duration_time: asset_duration_time,
            tc_format: asset_tc_format,
            has_audio,
            audio_channels,
            audio_rate,
        });
        asset_index_by_path.insert(entry.source_path.clone(), idx);
    }

    // Compute optional background music and ducking plan.
    let music_enabled =
        export_options.include_music && music_rules.enabled && !music_tracks.is_empty();
    let mix_plan = if music_enabled {
        compute_audio_mix_plan(plan, clips, music_tracks, music_rules)
    } else {
        AudioMixPlan::default()
    };

    let music_tracks_by_id: HashMap<&str, &MusicTrack> = music_tracks
        .iter()
        .map(|track| (track.id.as_str(), track))
        .collect();
    let mut music_assets: Vec<AudioAssetResource> = Vec::new();
    let mut music_asset_ids: HashMap<PathBuf, String> = HashMap::new();

    for placement in &mix_plan.music_placements {
        if music_asset_ids.contains_key(&placement.source_path) {
            continue;
        }
        let asset_id = format!("r{next_res_id}");
        next_res_id += 1;

        let src_url = path_to_file_url(&placement.source_path)?;
        let name = clip_display_name(&placement.source_path);
        let raw_dur = music_tracks_by_id
            .get(placement.track_id.as_str())
            .map(|track| track.duration_secs)
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(placement.source_start_secs + placement.duration_secs);
        let dur_str = if raw_dur.is_finite() && raw_dur > 0.0 {
            RationalTime::from_seconds_snapped(raw_dur, timeline.fps_num, timeline.fps_den)
                .unwrap_or_else(|_| RationalTime::zero())
                .to_fcpxml_string()
        } else {
            "0s".to_string()
        };

        music_asset_ids.insert(placement.source_path.clone(), asset_id.clone());
        music_assets.push(AudioAssetResource {
            id: asset_id,
            name,
            src_url,
            duration: dur_str,
            audio_channels: 2,
            audio_rate: 48_000,
        });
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
    let one_frame_str = frame_duration(timeline.fps_num, timeline.fps_den).to_fcpxml_string();
    let ducking_active = export_options.include_ducking && music_rules.ducking_enabled;
    let has_music_or_markers = !mix_plan.music_placements.is_empty()
        || (ducking_active
            && matches!(
                export_options.ducking_fallback_mode,
                DuckingFallbackMode::Segmented | DuckingFallbackMode::MarkersOnly
            )
            && !mix_plan.duck_markers.is_empty());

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

    for music_asset in &music_assets {
        let mut elem = BytesStart::new("asset");
        let channels_str = music_asset.audio_channels.to_string();
        let rate_str = music_asset.audio_rate.to_string();
        elem.push_attribute(("id", music_asset.id.as_str()));
        elem.push_attribute(("name", music_asset.name.as_str()));
        elem.push_attribute(("start", "0s"));
        elem.push_attribute(("duration", music_asset.duration.as_str()));
        elem.push_attribute(("hasAudio", "1"));
        elem.push_attribute(("audioSources", "1"));
        elem.push_attribute(("audioChannels", channels_str.as_str()));
        elem.push_attribute(("audioRate", rate_str.as_str()));

        write_event(&mut writer, Event::Start(elem))?;
        let mut media_rep = BytesStart::new("media-rep");
        media_rep.push_attribute(("kind", "original-media"));
        media_rep.push_attribute(("src", music_asset.src_url.as_str()));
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

    for (entry_idx, (entry, offset)) in plan.entries.iter().zip(entry_offsets.iter()).enumerate() {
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

        let has_jl_or_fades = entry.j_cut_frames.unwrap_or(0) > 0
            || entry.l_cut_frames.unwrap_or(0) > 0
            || entry.audio_fade_in_frames > 0
            || entry.audio_fade_out_frames > 0;
        let use_detached_audio =
            export_options.include_jl_cuts && asset.has_audio && has_jl_or_fades;

        let mut clip_tag = BytesStart::new("asset-clip");
        clip_tag.push_attribute(("name", clip_name.as_str()));
        clip_tag.push_attribute(("ref", asset.id.as_str()));
        clip_tag.push_attribute(("offset", offset_str.as_str()));
        clip_tag.push_attribute(("start", start_str.as_str()));
        clip_tag.push_attribute(("duration", duration_str.as_str()));
        clip_tag.push_attribute(("format", asset.format_id.as_str()));
        clip_tag.push_attribute(("tcFormat", asset.tc_format));
        if use_detached_audio {
            clip_tag.push_attribute(("srcEnable", "video"));
        }
        clip_tag.push_attribute(("enabled", "1"));

        let volume_db = entry
            .gain_db
            .filter(|db| db.is_finite() && db.abs() >= 0.05);
        let attach_music = entry_idx == 0 && has_music_or_markers;
        let has_children = use_detached_audio || volume_db.is_some() || attach_music;

        if has_children {
            write_event(&mut writer, Event::Start(clip_tag))?;

            if use_detached_audio {
                write_detached_jl_audio(
                    &mut writer,
                    entry,
                    asset,
                    &clip_name,
                    *offset,
                    clip_start,
                    volume_db,
                    timeline,
                )?;
            } else if let Some(db) = volume_db {
                let amount = format!("{db:+.1}dB");
                let mut vol_tag = BytesStart::new("adjust-volume");
                vol_tag.push_attribute(("amount", amount.as_str()));
                write_event(&mut writer, Event::Empty(vol_tag))?;
            }

            if attach_music {
                let music_ctx = MusicRenderContext {
                    timeline,
                    tc_format,
                    first_clip_start: clip_start,
                    one_frame_str: &one_frame_str,
                    music_asset_ids: &music_asset_ids,
                    mix_plan: &mix_plan,
                    ducking_active,
                    ducking_mode: export_options.ducking_fallback_mode,
                };
                write_music_and_markers(&mut writer, &music_ctx)?;
            }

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

/// Atomically exports a V1-compatible FCPXML document to `output_path`.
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

/// Atomically exports a V2 FCPXML document (with J/L-cuts, fades, music, and ducking) to
/// `output_path`.
#[allow(clippy::too_many_arguments)]
pub fn export_fcpxml_v2_to_file(
    output_path: &Path,
    project_name: &str,
    timeline: &TimelineSettings,
    plan: &CutPlan,
    clips: &[Clip],
    music_tracks: &[MusicTrack],
    music_rules: &MusicRules,
    export_options: &ExportOptions,
) -> Result<()> {
    let xml = export_fcpxml_v2(
        project_name,
        timeline,
        plan,
        clips,
        music_tracks,
        music_rules,
        export_options,
    )?;
    atomic_write(output_path, xml.as_bytes())?;
    tracing::info!(
        path = %output_path.display(),
        entries = plan.entries.len(),
        music_tracks = music_tracks.len(),
        version = %timeline.fcpxml_version,
        "Exported V2 FCPXML file"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_detached_jl_audio(
    writer: &mut Writer<Vec<u8>>,
    entry: &CutEntry,
    asset: &AssetResource,
    clip_name: &str,
    timeline_offset: RationalTime,
    parent_clip_start: RationalTime,
    volume_db: Option<f32>,
    timeline: &TimelineSettings,
) -> Result<()> {
    let one_frame = frame_duration(timeline.fps_num, timeline.fps_den);
    let j_frames = i64::from(entry.j_cut_frames.unwrap_or(0).max(0));
    let l_frames = i64::from(entry.l_cut_frames.unwrap_or(0).max(0));

    let raw_j = scale_frame_duration(one_frame, j_frames)?;
    let max_j_timeline = clamp_non_negative(timeline_offset);
    let max_j_source = clamp_non_negative(entry.in_point);
    let j_time = rational_min(raw_j, rational_min(max_j_timeline, max_j_source));

    let raw_l = scale_frame_duration(one_frame, l_frames)?;
    let l_time = if let Some(src_dur) = asset.duration_time {
        let clip_out = entry.in_point.add(entry.duration)?;
        let remaining = clamp_non_negative(src_dur.sub(clip_out)?);
        rational_min(raw_l, remaining)
    } else {
        raw_l
    };

    let audio_local_offset = parent_clip_start.sub(j_time)?;
    let audio_start = asset.start.add(entry.in_point)?.sub(j_time)?;
    let audio_duration = entry.duration.add(j_time)?.add(l_time)?;

    let audio_name = format!("{clip_name} (Audio)");
    let offset_str = audio_local_offset.to_fcpxml_string();
    let start_str = audio_start.to_fcpxml_string();
    let duration_str = audio_duration.to_fcpxml_string();

    let mut audio_tag = BytesStart::new("asset-clip");
    audio_tag.push_attribute(("name", audio_name.as_str()));
    audio_tag.push_attribute(("ref", asset.id.as_str()));
    audio_tag.push_attribute(("lane", "-1"));
    audio_tag.push_attribute(("offset", offset_str.as_str()));
    audio_tag.push_attribute(("start", start_str.as_str()));
    audio_tag.push_attribute(("duration", duration_str.as_str()));
    audio_tag.push_attribute(("format", asset.format_id.as_str()));
    audio_tag.push_attribute(("tcFormat", asset.tc_format));
    audio_tag.push_attribute(("srcEnable", "audio"));
    audio_tag.push_attribute(("audioRole", "dialogue"));
    audio_tag.push_attribute(("enabled", "1"));

    let fade_in_rt = if entry.audio_fade_in_frames > 0 {
        let rt = scale_frame_duration(one_frame, i64::from(entry.audio_fade_in_frames))?;
        (rt.num > 0).then_some(rt)
    } else {
        None
    };
    let fade_out_rt = if entry.audio_fade_out_frames > 0 {
        let rt = scale_frame_duration(one_frame, i64::from(entry.audio_fade_out_frames))?;
        (rt.num > 0).then_some(rt)
    } else {
        None
    };

    let has_children = volume_db.is_some() || fade_in_rt.is_some() || fade_out_rt.is_some();
    if !has_children {
        return write_event(writer, Event::Empty(audio_tag));
    }

    write_event(writer, Event::Start(audio_tag))?;
    if let Some(db) = volume_db {
        let amount = format!("{db:+.1}dB");
        let mut vol_tag = BytesStart::new("adjust-volume");
        vol_tag.push_attribute(("amount", amount.as_str()));
        write_event(writer, Event::Empty(vol_tag))?;
    }
    if let Some(fade_in) = fade_in_rt {
        let dur_str = fade_in.to_fcpxml_string();
        write_fade(writer, "fadeIn", &dur_str, Some("easeInOut"))?;
    }
    if let Some(fade_out) = fade_out_rt {
        let dur_str = fade_out.to_fcpxml_string();
        write_fade(writer, "fadeOut", &dur_str, Some("easeInOut"))?;
    }
    write_event(writer, Event::End(BytesEnd::new("asset-clip")))
}

fn write_music_and_markers(
    writer: &mut Writer<Vec<u8>>,
    ctx: &MusicRenderContext<'_>,
) -> Result<()> {
    if !ctx.ducking_active {
        for placement in &ctx.mix_plan.music_placements {
            write_static_music_placement(writer, ctx, placement)?;
        }
        return Ok(());
    }

    match ctx.ducking_mode {
        DuckingFallbackMode::Keyframes => {
            for placement in &ctx.mix_plan.music_placements {
                write_keyframed_music_placement(writer, ctx, placement)?;
            }
        }
        DuckingFallbackMode::Segmented => {
            for placement in &ctx.mix_plan.music_placements {
                write_segmented_music_placement(writer, ctx, placement)?;
            }
            write_duck_markers(writer, ctx)?;
        }
        DuckingFallbackMode::MarkersOnly => {
            for placement in &ctx.mix_plan.music_placements {
                write_static_music_placement(writer, ctx, placement)?;
            }
            write_duck_markers(writer, ctx)?;
        }
    }

    Ok(())
}

fn write_static_music_placement(
    writer: &mut Writer<Vec<u8>>,
    ctx: &MusicRenderContext<'_>,
    placement: &MusicPlacement,
) -> Result<()> {
    let Some(asset_id) = ctx.music_asset_ids.get(&placement.source_path) else {
        return Ok(());
    };
    let fps_num = ctx.timeline.fps_num;
    let fps_den = ctx.timeline.fps_den;

    let tl_start_secs = placement.timeline_start_secs.max(0.0);
    let src_start_secs = placement.source_start_secs.max(0.0);
    let dur_secs = placement.duration_secs.max(0.0);

    let tl_start = RationalTime::from_seconds_snapped(tl_start_secs, fps_num, fps_den)?;
    let local_offset = ctx.first_clip_start.add(tl_start)?;
    let src_start = RationalTime::from_seconds_snapped(src_start_secs, fps_num, fps_den)?;
    let dur = RationalTime::from_seconds_snapped(dur_secs, fps_num, fps_den)?;
    if dur.num <= 0 {
        return Ok(());
    }

    let fade_in = snapped_optional_fade(placement.fade_in_secs, dur, fps_num, fps_den)?;
    let fade_out = snapped_optional_fade(placement.fade_out_secs, dur, fps_num, fps_den)?;
    let volume_db = (placement.gain_db.is_finite() && placement.gain_db.abs() >= 0.05)
        .then_some(placement.gain_db);

    let name = clip_display_name(&placement.source_path);
    let offset_str = local_offset.to_fcpxml_string();
    let start_str = src_start.to_fcpxml_string();
    let dur_str = dur.to_fcpxml_string();

    let clip_tag = build_music_clip_tag(
        &name,
        asset_id,
        &offset_str,
        &start_str,
        &dur_str,
        ctx.tc_format,
    );

    if volume_db.is_none() && fade_in.is_none() && fade_out.is_none() {
        return write_event(writer, Event::Empty(clip_tag));
    }

    write_event(writer, Event::Start(clip_tag))?;
    if let Some(db) = volume_db {
        let amount = format_db_value(db);
        let mut vol_tag = BytesStart::new("adjust-volume");
        vol_tag.push_attribute(("amount", amount.as_str()));
        write_event(writer, Event::Empty(vol_tag))?;
    }
    if let Some(fi) = fade_in {
        let fi_str = fi.to_fcpxml_string();
        write_fade(writer, "fadeIn", &fi_str, Some("easeInOut"))?;
    }
    if let Some(fo) = fade_out {
        let fo_str = fo.to_fcpxml_string();
        write_fade(writer, "fadeOut", &fo_str, Some("easeInOut"))?;
    }
    write_event(writer, Event::End(BytesEnd::new("asset-clip")))
}

fn write_keyframed_music_placement(
    writer: &mut Writer<Vec<u8>>,
    ctx: &MusicRenderContext<'_>,
    placement: &MusicPlacement,
) -> Result<()> {
    let Some(asset_id) = ctx.music_asset_ids.get(&placement.source_path) else {
        return Ok(());
    };
    let fps_num = ctx.timeline.fps_num;
    let fps_den = ctx.timeline.fps_den;

    let tl_start_secs = placement.timeline_start_secs.max(0.0);
    let src_start_secs = placement.source_start_secs.max(0.0);
    let dur_secs = placement.duration_secs.max(0.0);

    let tl_start = RationalTime::from_seconds_snapped(tl_start_secs, fps_num, fps_den)?;
    let local_offset = ctx.first_clip_start.add(tl_start)?;
    let src_start = RationalTime::from_seconds_snapped(src_start_secs, fps_num, fps_den)?;
    let dur = RationalTime::from_seconds_snapped(dur_secs, fps_num, fps_den)?;
    if dur.num <= 0 {
        return Ok(());
    }

    let fade_in = snapped_optional_fade(placement.fade_in_secs, dur, fps_num, fps_den)?;
    let fade_out = snapped_optional_fade(placement.fade_out_secs, dur, fps_num, fps_den)?;

    let name = clip_display_name(&placement.source_path);
    let offset_str = local_offset.to_fcpxml_string();
    let start_str = src_start.to_fcpxml_string();
    let dur_str = dur.to_fcpxml_string();

    let clip_tag = build_music_clip_tag(
        &name,
        asset_id,
        &offset_str,
        &start_str,
        &dur_str,
        ctx.tc_format,
    );
    write_event(writer, Event::Start(clip_tag))?;

    let snapped_kfs = collect_snapped_keyframes(
        placement,
        &ctx.mix_plan.ducking_keyframes,
        fps_num,
        fps_den,
    )?;

    if !snapped_kfs.is_empty() {
        let base_amount = format_db_value(placement.gain_db);
        let mut vol_tag = BytesStart::new("adjust-volume");
        vol_tag.push_attribute(("amount", base_amount.as_str()));
        write_event(writer, Event::Start(vol_tag))?;

        let mut param_tag = BytesStart::new("param");
        param_tag.push_attribute(("name", "amount"));
        write_event(writer, Event::Start(param_tag))?;

        write_event(writer, Event::Start(BytesStart::new("keyframeAnimation")))?;
        for (kf_time, kf_db) in &snapped_kfs {
            let time_str = kf_time.to_fcpxml_string();
            let val_str = format_db_value(*kf_db);
            let mut kf_tag = BytesStart::new("keyframe");
            kf_tag.push_attribute(("time", time_str.as_str()));
            kf_tag.push_attribute(("value", val_str.as_str()));
            write_event(writer, Event::Empty(kf_tag))?;
        }
        write_event(writer, Event::End(BytesEnd::new("keyframeAnimation")))?;
        write_event(writer, Event::End(BytesEnd::new("param")))?;
        write_event(writer, Event::End(BytesEnd::new("adjust-volume")))?;
    } else if placement.gain_db.is_finite() && placement.gain_db.abs() >= 0.05 {
        let amount = format_db_value(placement.gain_db);
        let mut vol_tag = BytesStart::new("adjust-volume");
        vol_tag.push_attribute(("amount", amount.as_str()));
        write_event(writer, Event::Empty(vol_tag))?;
    }

    if let Some(fi) = fade_in {
        let fi_str = fi.to_fcpxml_string();
        write_fade(writer, "fadeIn", &fi_str, Some("easeInOut"))?;
    }
    if let Some(fo) = fade_out {
        let fo_str = fo.to_fcpxml_string();
        write_fade(writer, "fadeOut", &fo_str, Some("easeInOut"))?;
    }

    write_event(writer, Event::End(BytesEnd::new("asset-clip")))
}

fn write_segmented_music_placement(
    writer: &mut Writer<Vec<u8>>,
    ctx: &MusicRenderContext<'_>,
    placement: &MusicPlacement,
) -> Result<()> {
    let Some(asset_id) = ctx.music_asset_ids.get(&placement.source_path) else {
        return Ok(());
    };
    let fps_num = ctx.timeline.fps_num;
    let fps_den = ctx.timeline.fps_den;

    let tl_start_secs = placement.timeline_start_secs.max(0.0);
    let src_start_secs = placement.source_start_secs.max(0.0);
    let placement_start_rt = RationalTime::from_seconds_snapped(tl_start_secs, fps_num, fps_den)?;
    let placement_src_start_rt =
        RationalTime::from_seconds_snapped(src_start_secs, fps_num, fps_den)?;

    let mut sub_segments: Vec<(RationalTime, RationalTime, f32)> = Vec::new();
    if ctx.mix_plan.ducking_segments.is_empty() {
        let dur_secs = placement.duration_secs.max(0.0);
        let dur_rt = RationalTime::from_seconds_snapped(dur_secs, fps_num, fps_den)?;
        if dur_rt.num > 0 {
            sub_segments.push((placement_start_rt, dur_rt, 0.0));
        }
    } else {
        for seg in &ctx.mix_plan.ducking_segments {
            let sub_start = placement.timeline_start_secs.max(seg.start_secs);
            let sub_end = placement.timeline_end_secs.min(seg.end_secs);
            if sub_end <= sub_start + TIME_EPSILON {
                continue;
            }
            let start_rt =
                RationalTime::from_seconds_snapped(sub_start.max(0.0), fps_num, fps_den)?;
            let end_rt = RationalTime::from_seconds_snapped(sub_end.max(0.0), fps_num, fps_den)?;
            let dur_rt = end_rt.sub(start_rt)?;
            if dur_rt.num <= 0 {
                continue;
            }
            sub_segments.push((start_rt, dur_rt, seg.gain_db));
        }
    }

    let one_frame = frame_duration(fps_num, fps_den);
    let boundary_fade = scale_frame_duration(one_frame, SEGMENT_BOUNDARY_FADE_FRAMES)?;
    let base_name = clip_display_name(&placement.source_path);
    let total_subs = sub_segments.len();

    for (idx, &(seg_start_rt, seg_dur_rt, seg_gain_db)) in sub_segments.iter().enumerate() {
        let local_offset = ctx.first_clip_start.add(seg_start_rt)?;
        let delta_from_placement = clamp_non_negative(seg_start_rt.sub(placement_start_rt)?);
        let src_start = placement_src_start_rt.add(delta_from_placement)?;
        let combined_db = (placement.gain_db + seg_gain_db).clamp(MIN_VOLUME_DB, MAX_VOLUME_DB);

        let fade_in = if idx == 0 {
            snapped_optional_fade(placement.fade_in_secs, seg_dur_rt, fps_num, fps_den)?
        } else {
            let clamped = rational_min(boundary_fade, seg_dur_rt);
            (clamped.num > 0).then_some(clamped)
        };
        let fade_out = if idx + 1 == total_subs {
            snapped_optional_fade(placement.fade_out_secs, seg_dur_rt, fps_num, fps_den)?
        } else {
            let clamped = rational_min(boundary_fade, seg_dur_rt);
            (clamped.num > 0).then_some(clamped)
        };

        let offset_str = local_offset.to_fcpxml_string();
        let start_str = src_start.to_fcpxml_string();
        let dur_str = seg_dur_rt.to_fcpxml_string();
        let amount_str = format_db_value(combined_db);

        let clip_tag = build_music_clip_tag(
            &base_name,
            asset_id,
            &offset_str,
            &start_str,
            &dur_str,
            ctx.tc_format,
        );
        write_event(writer, Event::Start(clip_tag))?;

        let mut vol_tag = BytesStart::new("adjust-volume");
        vol_tag.push_attribute(("amount", amount_str.as_str()));
        write_event(writer, Event::Empty(vol_tag))?;

        if let Some(fi) = fade_in {
            let fi_str = fi.to_fcpxml_string();
            write_fade(writer, "fadeIn", &fi_str, Some("easeInOut"))?;
        }
        if let Some(fo) = fade_out {
            let fo_str = fo.to_fcpxml_string();
            write_fade(writer, "fadeOut", &fo_str, Some("easeInOut"))?;
        }

        write_event(writer, Event::End(BytesEnd::new("asset-clip")))?;
    }

    Ok(())
}

fn write_duck_markers(writer: &mut Writer<Vec<u8>>, ctx: &MusicRenderContext<'_>) -> Result<()> {
    let fps_num = ctx.timeline.fps_num;
    let fps_den = ctx.timeline.fps_den;
    for marker in &ctx.mix_plan.duck_markers {
        let secs = marker.time_secs.max(0.0);
        let snapped = RationalTime::from_seconds_snapped(secs, fps_num, fps_den)?;
        let marker_start = ctx.first_clip_start.add(snapped)?;
        let start_str = marker_start.to_fcpxml_string();
        write_marker(writer, &start_str, ctx.one_frame_str, &marker.label)?;
    }
    Ok(())
}

fn build_music_clip_tag<'a>(
    name: &'a str,
    asset_id: &'a str,
    offset: &'a str,
    start: &'a str,
    duration: &'a str,
    tc_format: &'a str,
) -> BytesStart<'a> {
    let mut clip = BytesStart::new("asset-clip");
    clip.push_attribute(("name", name));
    clip.push_attribute(("ref", asset_id));
    clip.push_attribute(("lane", "-2"));
    clip.push_attribute(("offset", offset));
    clip.push_attribute(("start", start));
    clip.push_attribute(("duration", duration));
    clip.push_attribute(("tcFormat", tc_format));
    clip.push_attribute(("srcEnable", "audio"));
    clip.push_attribute(("audioRole", "music"));
    clip.push_attribute(("enabled", "1"));
    clip
}

fn collect_snapped_keyframes(
    placement: &MusicPlacement,
    all_keyframes: &[VolumeKeyframe],
    fps_num: u32,
    fps_den: u32,
) -> Result<Vec<(RationalTime, f32)>> {
    if all_keyframes.is_empty() {
        return Ok(Vec::new());
    }

    let mut raw_points: Vec<(f64, f32)> = Vec::new();
    let start_duck = interpolate_ducking_gain(all_keyframes, placement.timeline_start_secs);
    raw_points.push((placement.timeline_start_secs, start_duck));

    for kf in all_keyframes {
        if kf.time_secs > placement.timeline_start_secs + TIME_EPSILON
            && kf.time_secs < placement.timeline_end_secs - TIME_EPSILON
        {
            raw_points.push((kf.time_secs, kf.gain_db));
        }
    }

    let end_duck = interpolate_ducking_gain(all_keyframes, placement.timeline_end_secs);
    raw_points.push((placement.timeline_end_secs, end_duck));

    let base_gain = if placement.gain_db.is_finite() {
        placement.gain_db
    } else {
        0.0
    };

    let mut snapped: Vec<(RationalTime, f32)> = Vec::with_capacity(raw_points.len());
    for (tl_time, duck_db) in raw_points {
        let local_secs =
            (placement.source_start_secs + (tl_time - placement.timeline_start_secs)).max(0.0);
        let local_rt = RationalTime::from_seconds_snapped(local_secs, fps_num, fps_den)?;
        let duck = if duck_db.is_finite() { duck_db } else { 0.0 };
        let combined = (base_gain + duck).clamp(MIN_VOLUME_DB, MAX_VOLUME_DB);

        if let Some(last) = snapped.last_mut() {
            if last.0 == local_rt {
                last.1 = combined;
                continue;
            }
        }
        snapped.push((local_rt, combined));
    }

    Ok(snapped)
}

fn interpolate_ducking_gain(keyframes: &[VolumeKeyframe], time_secs: f64) -> f32 {
    if keyframes.is_empty() {
        return 0.0;
    }
    if time_secs <= keyframes[0].time_secs {
        return keyframes[0].gain_db;
    }
    for pair in keyframes.windows(2) {
        if time_secs <= pair[1].time_secs {
            let span = pair[1].time_secs - pair[0].time_secs;
            if span <= TIME_EPSILON {
                return pair[1].gain_db;
            }
            let frac = ((time_secs - pair[0].time_secs) / span).clamp(0.0, 1.0) as f32;
            return pair[0].gain_db + (pair[1].gain_db - pair[0].gain_db) * frac;
        }
    }
    keyframes.last().map_or(0.0, |kf| kf.gain_db)
}

fn snapped_optional_fade(
    fade_secs: f64,
    max_duration: RationalTime,
    fps_num: u32,
    fps_den: u32,
) -> Result<Option<RationalTime>> {
    if !fade_secs.is_finite() || fade_secs <= 0.0 {
        return Ok(None);
    }
    let snapped = RationalTime::from_seconds_snapped(fade_secs, fps_num, fps_den)?;
    let clamped = rational_min(clamp_non_negative(snapped), max_duration);
    Ok((clamped.num > 0).then_some(clamped))
}

fn scale_frame_duration(one_frame: RationalTime, frames: i64) -> Result<RationalTime> {
    if frames <= 0 || one_frame.num <= 0 {
        return Ok(RationalTime::zero());
    }
    let scaled_num = one_frame.num.checked_mul(frames).ok_or_else(|| {
        CutError::FcpxmlExport(format!("Frame count {frames} overflows rational time"))
    })?;
    RationalTime::new(scaled_num, one_frame.den)
}

fn clamp_non_negative(time: RationalTime) -> RationalTime {
    if time.num > 0 {
        time
    } else {
        RationalTime::zero()
    }
}

fn rational_cmp(a: RationalTime, b: RationalTime) -> Ordering {
    let lhs = i128::from(a.num) * i128::from(b.den);
    let rhs = i128::from(b.num) * i128::from(a.den);
    lhs.cmp(&rhs)
}

fn rational_min(a: RationalTime, b: RationalTime) -> RationalTime {
    if rational_cmp(a, b) == Ordering::Greater {
        b
    } else {
        a
    }
}

fn format_db_value(db: f32) -> String {
    if !db.is_finite() || db.abs() < 0.05 {
        "0.0dB".to_string()
    } else {
        format!("{db:+.1}dB")
    }
}

pub(super) fn write_event(writer: &mut Writer<Vec<u8>>, event: Event<'_>) -> Result<()> {
    writer
        .write_event(event)
        .map_err(|err| CutError::FcpxmlExport(format!("XML writer error: {err}")))
}

pub(super) fn write_fade(
    writer: &mut Writer<Vec<u8>>,
    tag_name: &str,
    duration: &str,
    fade_type: Option<&str>,
) -> Result<()> {
    let mut fade = BytesStart::new(tag_name);
    if let Some(kind) = fade_type {
        fade.push_attribute(("type", kind));
    }
    fade.push_attribute(("duration", duration));
    write_event(writer, Event::Empty(fade))
}

pub(super) fn write_marker(
    writer: &mut Writer<Vec<u8>>,
    start: &str,
    duration: &str,
    value: &str,
) -> Result<()> {
    let mut marker = BytesStart::new("marker");
    marker.push_attribute(("start", start));
    marker.push_attribute(("duration", duration));
    marker.push_attribute(("value", value));
    write_event(writer, Event::Empty(marker))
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

pub(super) fn clip_display_name(path: &Path) -> String {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::time::Instant;

    use chrono::Utc;
    use quick_xml::events::Event;
    use quick_xml::Reader;

    use crate::models::{
        AnalysisCacheKey, Clip, ClipAnalysis, ClipDecision, CutEntry, CutPlan, CutRules,
        DuckingFallbackMode, ExportOptions, JlCutRules, MediaMetadata, MusicRules, MusicTrack,
        Orientation, RationalTime, TimeWindowMetrics, TimelineSettings,
    };
    use crate::planner::generate_cut_plan_from_parts;

    use super::{export_fcpxml, export_fcpxml_v2};

    fn assert_well_formed_xml(xml: &str) {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(true);
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(err) => panic!("Generated XML is not well-formed: {err}"),
            }
            buf.clear();
        }
    }

    fn test_timeline() -> TimelineSettings {
        TimelineSettings {
            fps_num: 25,
            fps_den: 1,
            width: 1920,
            height: 1080,
            fcpxml_version: "1.9".to_string(),
        }
    }

    fn make_clip(id: &str, name: &str, duration_secs: f64, has_speech: bool) -> Clip {
        let source_path = PathBuf::from(format!("C:/test/{name}.mp4"));
        let windows = if has_speech {
            vec![TimeWindowMetrics {
                start_secs: 0.0,
                end_secs: duration_secs,
                sharpness: 0.8,
                mean_luma: 0.5,
                clipped_black_ratio: 0.0,
                clipped_white_ratio: 0.0,
                shake_score: 0.1,
                motion_amount: 0.3,
                is_black: false,
                is_freeze: false,
                scene_change: false,
                audio_rms_db: Some(-18.0),
                speech_activity: true,
                end_click_detected: false,
                quality_score: 0.85,
            }]
        } else {
            vec![TimeWindowMetrics {
                start_secs: 0.0,
                end_secs: duration_secs,
                sharpness: 0.8,
                mean_luma: 0.5,
                clipped_black_ratio: 0.0,
                clipped_white_ratio: 0.0,
                shake_score: 0.1,
                motion_amount: 0.3,
                is_black: false,
                is_freeze: false,
                scene_change: false,
                audio_rms_db: Some(-30.0),
                speech_activity: false,
                end_click_detected: false,
                quality_score: 0.85,
            }]
        };

        Clip {
            id: id.to_string(),
            source_path: source_path.clone(),
            file_size: 1_000_000,
            modified_unix_secs: 1_700_000_000,
            metadata: Some(MediaMetadata {
                duration_secs,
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
                camera_model: Some("TestCam".to_string()),
                gps: None,
                timecode: None,
                timecode_fps_num: None,
                timecode_fps_den: None,
                probe_version: 3,
            }),
            thumbnails: Vec::new(),
            analysis: Some(ClipAnalysis {
                cache_key: AnalysisCacheKey {
                    source_path,
                    file_size: 1_000_000,
                    modified_unix_secs: 1_700_000_000,
                },
                window_secs: duration_secs,
                windows,
                overall_score: 0.85,
                mean_audio_rms_db: Some(if has_speech { -18.0 } else { -30.0 }),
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

    fn make_three_clip_plan(timeline: &TimelineSettings) -> (Vec<Clip>, CutPlan) {
        let clips = vec![
            make_clip("c1", "clip_01", 6.0, false),
            make_clip("c2", "clip_02_speech", 6.0, true),
            make_clip("c3", "clip_03", 6.0, false),
        ];

        let entries = vec![
            CutEntry {
                clip_id: "c1".to_string(),
                source_path: clips[0].source_path.clone(),
                in_point: RationalTime::new(0, 1).expect("valid"),
                duration: RationalTime::new(4, 1).expect("valid"),
                timeline_offset: RationalTime::new(0, 1).expect("valid"),
                gain_db: Some(-3.0),
                speech_protected: false,
                end_click_trimmed: false,
                locked: false,
                j_cut_frames: Some(10),
                l_cut_frames: None,
                audio_fade_in_frames: 3,
                audio_fade_out_frames: 3,
                skip_or_move_reason: None,
            },
            CutEntry {
                clip_id: "c2".to_string(),
                source_path: clips[1].source_path.clone(),
                in_point: RationalTime::new(1, 1).expect("valid"),
                duration: RationalTime::new(4, 1).expect("valid"),
                timeline_offset: RationalTime::new(4, 1).expect("valid"),
                gain_db: Some(2.5),
                speech_protected: true,
                end_click_trimmed: false,
                locked: false,
                j_cut_frames: Some(10),
                l_cut_frames: Some(10),
                audio_fade_in_frames: 3,
                audio_fade_out_frames: 3,
                skip_or_move_reason: None,
            },
            CutEntry {
                clip_id: "c3".to_string(),
                source_path: clips[2].source_path.clone(),
                in_point: RationalTime::new(1, 1).expect("valid"),
                duration: RationalTime::new(4, 1).expect("valid"),
                timeline_offset: RationalTime::new(8, 1).expect("valid"),
                gain_db: None,
                speech_protected: false,
                end_click_trimmed: false,
                locked: false,
                j_cut_frames: None,
                l_cut_frames: None,
                audio_fade_in_frames: 0,
                audio_fade_out_frames: 0,
                skip_or_move_reason: None,
            },
        ];

        let plan = CutPlan {
            created_at: Utc::now(),
            seed: 42,
            timeline: timeline.clone(),
            total_duration: RationalTime::new(12, 1).expect("valid"),
            entries,
            excluded_clip_ids: Vec::new(),
            skipped_clip_reasons: BTreeMap::new(),
        };

        (clips, plan)
    }

    fn make_music_setup() -> ([MusicTrack; 1], MusicRules) {
        let track = MusicTrack {
            id: "m1".to_string(),
            source_path: PathBuf::from("C:/test/music_bed.wav"),
            duration_secs: 20.0,
            gain_db: -6.0,
            beats_secs: Vec::new(),
        };
        let rules = MusicRules {
            enabled: true,
            fade_in_secs: 1.0,
            fade_out_secs: 1.0,
            crossfade_secs: 2.0,
            ducking_enabled: true,
            duck_db: -12.0,
            duck_lead_in_secs: 0.4,
            duck_hold_out_secs: 0.4,
            duck_ramp_secs: 0.4,
            gap_bridge_secs: 1.0,
            non_speech_clip_gain_db: -6.0,
        };
        ([track], rules)
    }

    #[test]
    fn v1_export_remains_compatible_and_well_formed() {
        let timeline = test_timeline();
        let (clips, plan) = make_three_clip_plan(&timeline);

        let xml = export_fcpxml("V1 Compat", &timeline, &plan, &clips)
            .expect("v1 export should succeed");

        assert_well_formed_xml(&xml);
        assert!(xml.contains("<fcpxml version=\"1.9\">"));
        assert!(!xml.contains("srcEnable=\"video\""));
        assert!(!xml.contains("lane=\"-1\""));
        assert!(!xml.contains("lane=\"-2\""));
        assert!(xml.contains("<adjust-volume amount=\"-3.0dB\"/>"));
        assert!(xml.contains("<adjust-volume amount=\"+2.5dB\"/>"));
    }

    #[test]
    fn v2_jl_cuts_emit_detached_audio_with_exact_rational_times_and_fades() {
        let timeline = test_timeline();
        let (clips, plan) = make_three_clip_plan(&timeline);
        let options = ExportOptions {
            include_jl_cuts: true,
            include_music: false,
            include_ducking: false,
            ducking_fallback_mode: DuckingFallbackMode::Keyframes,
        };

        let xml = export_fcpxml_v2(
            "JL Test",
            &timeline,
            &plan,
            &clips,
            &[],
            &MusicRules::default(),
            &options,
        )
        .expect("v2 jl export should succeed");

        assert_well_formed_xml(&xml);
        assert!(xml.contains("srcEnable=\"video\""));
        assert!(xml.contains("lane=\"-1\""));
        assert!(xml.contains("srcEnable=\"audio\""));
        assert!(xml.contains("audioRole=\"dialogue\""));

        // Clip 2: parent start=1s, j=10/25s=2/5s, l=10/25s=2/5s
        // -> local offset = 1 - 2/5 = 3/5s, start = 3/5s, duration = 4 + 2/5 + 2/5 = 24/5s
        let expected_jl = "offset=\"3/5s\" start=\"3/5s\" duration=\"24/5s\"";
        let expected_fade_in = "<fadeIn type=\"easeInOut\" duration=\"3/25s\"/>";
        let expected_fade_out = "<fadeOut type=\"easeInOut\" duration=\"3/25s\"/>";
        assert!(xml.contains(expected_jl));
        assert!(xml.contains("<adjust-volume amount=\"+2.5dB\"/>"));
        assert!(xml.contains(expected_fade_in));
        assert!(xml.contains(expected_fade_out));

        // Clip 1 has offset=0s, so j_cut_frames=10 clamps to 0s -> offset=0s start=0s duration=4s
        let expected_clamped = "lane=\"-1\" offset=\"0s\" start=\"0s\" duration=\"4/1s\"";
        assert!(xml.contains(expected_clamped));

        // Clip 3 has no J/L or fades, so only 2 detached lane="-1" clips exist.
        let detached_count = xml.matches("lane=\"-1\"").count();
        assert_eq!(detached_count, 2);
    }

    #[test]
    fn v2_include_jl_cuts_false_emits_standard_combined_clips() {
        let timeline = test_timeline();
        let (clips, plan) = make_three_clip_plan(&timeline);
        let options = ExportOptions {
            include_jl_cuts: false,
            include_music: false,
            include_ducking: false,
            ducking_fallback_mode: DuckingFallbackMode::Keyframes,
        };

        let xml = export_fcpxml_v2(
            "No JL",
            &timeline,
            &plan,
            &clips,
            &[],
            &MusicRules::default(),
            &options,
        )
        .expect("v2 export with jl disabled should succeed");

        assert_well_formed_xml(&xml);
        assert!(!xml.contains("srcEnable=\"video\""));
        assert!(!xml.contains("lane=\"-1\""));
        assert!(!xml.contains("<fadeIn"));
        assert!(xml.contains("<adjust-volume amount=\"-3.0dB\"/>"));
        assert!(xml.contains("<adjust-volume amount=\"+2.5dB\"/>"));
    }

    #[test]
    fn v2_music_keyframes_mode_emits_keyframe_animation_on_lane_minus_2() {
        let timeline = test_timeline();
        let (clips, plan) = make_three_clip_plan(&timeline);
        let (music_tracks, music_rules) = make_music_setup();
        let options = ExportOptions {
            include_jl_cuts: false,
            include_music: true,
            include_ducking: true,
            ducking_fallback_mode: DuckingFallbackMode::Keyframes,
        };

        let xml = export_fcpxml_v2(
            "Music Keyframes",
            &timeline,
            &plan,
            &clips,
            &music_tracks,
            &music_rules,
            &options,
        )
        .expect("keyframed music export should succeed");

        assert_well_formed_xml(&xml);
        assert!(xml.contains("music_bed.wav"));
        assert!(xml.contains("lane=\"-2\""));
        assert!(xml.contains("audioRole=\"music\""));
        assert!(xml.contains("<param name=\"amount\">"));
        assert!(xml.contains("<keyframeAnimation>"));
        // Base -6.0dB + unducked 0.0dB = -6.0dB; base -6.0dB + duck -12.0dB = -18.0dB
        let fade_in_1s = "<fadeIn type=\"easeInOut\" duration=\"1/1s\"/>";
        let fade_out_1s = "<fadeOut type=\"easeInOut\" duration=\"1/1s\"/>";
        assert!(xml.contains("value=\"-6.0dB\""));
        assert!(xml.contains("value=\"-18.0dB\""));
        assert!(xml.contains(fade_in_1s));
        assert!(xml.contains(fade_out_1s));
        assert!(!xml.contains("<marker "));
    }

    #[test]
    fn v2_music_segmented_mode_splits_segments_with_boundary_fades_and_markers() {
        let timeline = test_timeline();
        let (clips, plan) = make_three_clip_plan(&timeline);
        let (music_tracks, music_rules) = make_music_setup();
        let options = ExportOptions {
            include_jl_cuts: false,
            include_music: true,
            include_ducking: true,
            ducking_fallback_mode: DuckingFallbackMode::Segmented,
        };

        let xml = export_fcpxml_v2(
            "Music Segmented",
            &timeline,
            &plan,
            &clips,
            &music_tracks,
            &music_rules,
            &options,
        )
        .expect("segmented music export should succeed");

        assert_well_formed_xml(&xml);
        assert!(!xml.contains("<keyframeAnimation>"));
        let music_clip_count = xml.matches("lane=\"-2\"").count();
        assert_eq!(music_clip_count, 3);
        let fade_in_1s = "<fadeIn type=\"easeInOut\" duration=\"1/1s\"/>";
        let fade_in_3f = "<fadeIn type=\"easeInOut\" duration=\"3/25s\"/>";
        let fade_out_3f = "<fadeOut type=\"easeInOut\" duration=\"3/25s\"/>";
        let fade_out_1s = "<fadeOut type=\"easeInOut\" duration=\"1/1s\"/>";
        assert!(xml.contains("<adjust-volume amount=\"-6.0dB\"/>"));
        assert!(xml.contains("<adjust-volume amount=\"-18.0dB\"/>"));
        assert!(xml.contains(fade_in_1s));
        assert!(xml.contains(fade_in_3f));
        assert!(xml.contains(fade_out_3f));
        assert!(xml.contains(fade_out_1s));
        assert!(xml.contains("<marker "));
        assert!(xml.contains("Ducking Start"));
        assert!(xml.contains("Ducking Ende"));
    }

    #[test]
    fn v2_music_markers_only_mode_emits_base_music_and_markers() {
        let timeline = test_timeline();
        let (clips, plan) = make_three_clip_plan(&timeline);
        let (music_tracks, music_rules) = make_music_setup();
        let options = ExportOptions {
            include_jl_cuts: false,
            include_music: true,
            include_ducking: true,
            ducking_fallback_mode: DuckingFallbackMode::MarkersOnly,
        };

        let xml = export_fcpxml_v2(
            "Music MarkersOnly",
            &timeline,
            &plan,
            &clips,
            &music_tracks,
            &music_rules,
            &options,
        )
        .expect("markers-only music export should succeed");

        assert_well_formed_xml(&xml);
        assert!(!xml.contains("<keyframeAnimation>"));
        let music_clip_count = xml.matches("lane=\"-2\"").count();
        assert_eq!(music_clip_count, 1);
        assert!(xml.contains("<adjust-volume amount=\"-6.0dB\"/>"));
        assert!(!xml.contains("<adjust-volume amount=\"-18.0dB\"/>"));
        assert!(xml.contains("<marker "));
        assert!(xml.contains("Ducking Start"));
        assert!(xml.contains("Ducking Ende"));
    }

    #[test]
    fn benchmark_300_clips_plan_and_v2_export() {
        let timeline = test_timeline();
        let clips: Vec<Clip> = (0..300)
            .map(|i| {
                let id = format!("clip_{i:03}");
                let name = format!("holiday_{i:03}");
                let mut clip = make_clip(&id, &name, 6.0, i % 5 == 0);
                clip.modified_unix_secs = 1_700_000_000 + (i as i64) * 30;
                clip
            })
            .collect();

        let (music_tracks, music_rules) = make_music_setup();
        let rules = CutRules {
            jl_cuts: JlCutRules {
                enabled: true,
                ..JlCutRules::default()
            },
            music: music_rules.clone(),
            ..CutRules::default()
        };

        let options = ExportOptions {
            include_jl_cuts: true,
            include_music: true,
            include_ducking: true,
            ducking_fallback_mode: DuckingFallbackMode::Keyframes,
        };

        let started = Instant::now();
        let plan = generate_cut_plan_from_parts(&clips, &rules, &timeline)
            .expect("300-clip cut plan should succeed");
        let xml = export_fcpxml_v2(
            "Benchmark 300",
            &timeline,
            &plan,
            &clips,
            &music_tracks,
            &music_rules,
            &options,
        )
        .expect("300-clip v2 export should succeed");
        let elapsed = started.elapsed();

        assert_well_formed_xml(&xml);
        assert_eq!(plan.entries.len(), 300);
        assert!(xml.contains("lane=\"-2\""));
        assert!(
            elapsed.as_secs_f64() < 5.0,
            "300-clip plan + export took too long: {elapsed:?}"
        );
    }
}
