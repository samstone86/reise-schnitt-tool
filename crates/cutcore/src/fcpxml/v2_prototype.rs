//! Early DaVinci Resolve 21 V2 FCPXML 1.9 prototype generator (Milestone 8).
//!
//! Produces two standalone FCPXML 1.9 test timelines to verify how DaVinci Resolve 21 Free
//! imports V2 audio features:
//! - Primary spine video-only clips (`srcEnable="video"`) with detached J/L-cut audio on
//!   `lane="-1"` carrying `<adjust-volume>` and 3-frame (`3/25s`) `<fadeIn>`/`<fadeOut>`.
//! - Background music bed on `lane="-2"` with either `<keyframeAnimation>` volume ducking
//!   (primary prototype) or 3 static-gain music segments (segmented fallback).
//! - Timeline `<marker>` elements marking ducking start and end points.

use std::path::{Path, PathBuf};

use quick_xml::events::{BytesEnd, BytesStart, Event};
use quick_xml::Writer;

use crate::error::{CutError, Result};
use crate::url_codec::path_to_file_url;

const FCPXML_VERSION: &str = "1.9";
const FORMAT_ID: &str = "r1";
const FORMAT_NAME: &str = "FFVideoFormat1080p25";
const FRAME_DURATION: &str = "1/25s";
const COLOR_SPACE: &str = "1-1-1 (Rec. 709)";

const CLIP_SOURCE_DURATION: &str = "6s";
const MUSIC_SOURCE_DURATION: &str = "15s";
const SEQUENCE_DURATION: &str = "12s";

const FADE_3_FRAMES: &str = "3/25s";
const FADE_1_SEC: &str = "1/1s";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MusicDuckingMode {
    Keyframes,
    SegmentedFallback,
}

/// Generates a DaVinci Resolve 21 FCPXML 1.9 prototype document testing V2 J/L-cuts,
/// detached audio lanes (`lane="-1"`), audio fades, music `<keyframeAnimation>` ducking
/// on `lane="-2"`, and FCPXML `<marker>` elements.
pub fn generate_resolve21_v2_prototype_fcpxml(
    clip_paths: &[PathBuf; 3],
    music_path: &Path,
) -> Result<String> {
    generate_v2_fcpxml(
        clip_paths,
        music_path,
        "Leonardo V2 Resolve 21 Keyframes Prototype",
        MusicDuckingMode::Keyframes,
    )
}

/// Generates a DaVinci Resolve 21 FCPXML 1.9 prototype document using the segmented music
/// fallback strategy: splits the `lane="-2"` music bed into 3 contiguous segments with
/// static `<adjust-volume>` (`-6.0dB`, `-18.0dB`, `-6.0dB`) plus FCPXML `<marker>` cues.
pub fn generate_resolve21_v2_segmented_fallback_fcpxml(
    clip_paths: &[PathBuf; 3],
    music_path: &Path,
) -> Result<String> {
    generate_v2_fcpxml(
        clip_paths,
        music_path,
        "Leonardo V2 Resolve 21 Segmented Fallback Prototype",
        MusicDuckingMode::SegmentedFallback,
    )
}

fn generate_v2_fcpxml(
    clip_paths: &[PathBuf; 3],
    music_path: &Path,
    project_name: &str,
    music_mode: MusicDuckingMode,
) -> Result<String> {
    let clip_urls = [
        path_to_file_url(&clip_paths[0])?,
        path_to_file_url(&clip_paths[1])?,
        path_to_file_url(&clip_paths[2])?,
    ];
    let clip_names = [
        clip_display_name(&clip_paths[0]),
        clip_display_name(&clip_paths[1]),
        clip_display_name(&clip_paths[2]),
    ];
    let music_url = path_to_file_url(music_path)?;
    let music_name = clip_display_name(music_path);

    let mut writer = Writer::new_with_indent(Vec::new(), b' ', 4);

    let mut fcpxml_tag = BytesStart::new("fcpxml");
    fcpxml_tag.push_attribute(("version", FCPXML_VERSION));
    write_event(&mut writer, Event::Start(fcpxml_tag))?;

    // <resources>
    write_event(&mut writer, Event::Start(BytesStart::new("resources")))?;
    write_format_resource(&mut writer)?;

    let asset_ids = ["r2", "r3", "r4"];
    for idx in 0..3 {
        write_video_asset_resource(
            &mut writer,
            asset_ids[idx],
            &clip_names[idx],
            &clip_urls[idx],
        )?;
    }
    write_audio_asset_resource(&mut writer, "r5", &music_name, &music_url)?;

    write_event(&mut writer, Event::End(BytesEnd::new("resources")))?;

    // <library><event><project><sequence><spine>
    write_event(&mut writer, Event::Start(BytesStart::new("library")))?;

    let mut event_tag = BytesStart::new("event");
    event_tag.push_attribute(("name", project_name));
    write_event(&mut writer, Event::Start(event_tag))?;

    let mut project_tag = BytesStart::new("project");
    project_tag.push_attribute(("name", project_name));
    write_event(&mut writer, Event::Start(project_tag))?;

    let mut seq_tag = BytesStart::new("sequence");
    seq_tag.push_attribute(("format", FORMAT_ID));
    seq_tag.push_attribute(("duration", SEQUENCE_DURATION));
    seq_tag.push_attribute(("tcStart", "0s"));
    seq_tag.push_attribute(("tcFormat", "NDF"));
    write_event(&mut writer, Event::Start(seq_tag))?;

    write_event(&mut writer, Event::Start(BytesStart::new("spine")))?;

    // Clip 1 (0..4s, source 0..4s) — hosts Clip 1 audio, Clip 2 J-cut audio, music bed,
    // and the Ducking Start marker at 3.5s (7/2s).
    write_spine_video_clip_start(&mut writer, &clip_names[0], "r2", "0s", "0s", "4s")?;

    // Clip 1 detached audio on lane -1: 0s .. 3.6s (18/5s) to make room for Clip 2 J-cut.
    write_detached_audio_clip(
        &mut writer,
        &format!("{} (Audio)", clip_names[0]),
        "r2",
        "-1",
        "0s",
        "0s",
        "18/5s",
        "0.0dB",
        FADE_3_FRAMES,
        FADE_3_FRAMES,
    )?;

    // Clip 2 detached audio on lane -1: J-cut (-10 frames = -2/5s) at head and
    // L-cut (+10 frames = +2/5s) at tail -> timeline 3.6s..8.4s (duration 24/5s),
    // source 0.6s..5.4s (start 3/5s) matching Clip 2 video sync (source 1s at timeline 4s).
    write_detached_audio_clip(
        &mut writer,
        &format!("{} (J/L Audio)", clip_names[1]),
        "r3",
        "-1",
        "18/5s",
        "3/5s",
        "24/5s",
        "0.0dB",
        FADE_3_FRAMES,
        FADE_3_FRAMES,
    )?;

    // Music bed on lane -2 (either keyframed single clip or first 2 segments).
    match music_mode {
        MusicDuckingMode::Keyframes => {
            write_keyframed_music_clip(&mut writer, &music_name, "r5")?;
        }
        MusicDuckingMode::SegmentedFallback => {
            write_segmented_music_clip(
                &mut writer,
                &format!("{music_name} (Seg 1 -6dB)"),
                "r5",
                "0s",
                "0s",
                "7/2s",
                "-6.0dB",
                FADE_1_SEC,
                FADE_3_FRAMES,
            )?;
            write_segmented_music_clip(
                &mut writer,
                &format!("{music_name} (Seg 2 -18dB)"),
                "r5",
                "7/2s",
                "7/2s",
                "5s",
                "-18.0dB",
                FADE_3_FRAMES,
                FADE_3_FRAMES,
            )?;
        }
    }

    write_marker(
        &mut writer,
        "7/2s",
        FRAME_DURATION,
        "Ducking Start (-18 dB)",
    )?;
    write_event(&mut writer, Event::End(BytesEnd::new("asset-clip")))?;

    // Clip 2 (4..8s, source 1..5s) — video-only on primary spine.
    write_spine_video_clip_empty(&mut writer, &clip_names[1], "r3", "4s", "1s", "4s")?;

    // Clip 3 (8..12s, source 1..5s) — hosts Clip 3 audio (delayed +10 frames = +2/5s for
    // Clip 2's L-cut), optional music segment 3, and the Ducking End marker at 8.5s.
    write_spine_video_clip_start(&mut writer, &clip_names[2], "r4", "8s", "1s", "4s")?;

    // Clip 3 detached audio on lane -1: starts at local 7/5s (timeline 8.4s),
    // source start 7/5s (1.4s), duration 18/5s (3.6s) -> timeline 8.4s..12s.
    write_detached_audio_clip(
        &mut writer,
        &format!("{} (Audio)", clip_names[2]),
        "r4",
        "-1",
        "7/5s",
        "7/5s",
        "18/5s",
        "0.0dB",
        FADE_3_FRAMES,
        FADE_3_FRAMES,
    )?;

    if music_mode == MusicDuckingMode::SegmentedFallback {
        write_segmented_music_clip(
            &mut writer,
            &format!("{music_name} (Seg 3 -6dB)"),
            "r5",
            "3/2s",
            "17/2s",
            "7/2s",
            "-6.0dB",
            FADE_3_FRAMES,
            FADE_1_SEC,
        )?;
    }

    // Local 3/2s on Clip 3 (start=1s, offset=8s) maps to timeline 8.5s.
    write_marker(&mut writer, "3/2s", FRAME_DURATION, "Ducking End (-6 dB)")?;
    write_event(&mut writer, Event::End(BytesEnd::new("asset-clip")))?;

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

fn write_format_resource(writer: &mut Writer<Vec<u8>>) -> Result<()> {
    let mut elem = BytesStart::new("format");
    elem.push_attribute(("id", FORMAT_ID));
    elem.push_attribute(("name", FORMAT_NAME));
    elem.push_attribute(("frameDuration", FRAME_DURATION));
    elem.push_attribute(("width", "1920"));
    elem.push_attribute(("height", "1080"));
    elem.push_attribute(("colorSpace", COLOR_SPACE));
    write_event(writer, Event::Empty(elem))
}

fn write_video_asset_resource(
    writer: &mut Writer<Vec<u8>>,
    id: &str,
    name: &str,
    src_url: &str,
) -> Result<()> {
    let mut elem = BytesStart::new("asset");
    elem.push_attribute(("id", id));
    elem.push_attribute(("name", name));
    elem.push_attribute(("start", "0s"));
    elem.push_attribute(("duration", CLIP_SOURCE_DURATION));
    elem.push_attribute(("hasVideo", "1"));
    elem.push_attribute(("videoSources", "1"));
    elem.push_attribute(("format", FORMAT_ID));
    elem.push_attribute(("hasAudio", "1"));
    elem.push_attribute(("audioSources", "1"));
    elem.push_attribute(("audioChannels", "2"));
    elem.push_attribute(("audioRate", "48000"));
    write_event(writer, Event::Start(elem))?;

    let mut media_rep = BytesStart::new("media-rep");
    media_rep.push_attribute(("kind", "original-media"));
    media_rep.push_attribute(("src", src_url));
    write_event(writer, Event::Empty(media_rep))?;

    write_event(writer, Event::End(BytesEnd::new("asset")))
}

fn write_audio_asset_resource(
    writer: &mut Writer<Vec<u8>>,
    id: &str,
    name: &str,
    src_url: &str,
) -> Result<()> {
    let mut elem = BytesStart::new("asset");
    elem.push_attribute(("id", id));
    elem.push_attribute(("name", name));
    elem.push_attribute(("start", "0s"));
    elem.push_attribute(("duration", MUSIC_SOURCE_DURATION));
    elem.push_attribute(("hasAudio", "1"));
    elem.push_attribute(("audioSources", "1"));
    elem.push_attribute(("audioChannels", "2"));
    elem.push_attribute(("audioRate", "48000"));
    write_event(writer, Event::Start(elem))?;

    let mut media_rep = BytesStart::new("media-rep");
    media_rep.push_attribute(("kind", "original-media"));
    media_rep.push_attribute(("src", src_url));
    write_event(writer, Event::Empty(media_rep))?;

    write_event(writer, Event::End(BytesEnd::new("asset")))
}

fn build_spine_video_clip_tag<'a>(
    name: &'a str,
    asset_ref: &'a str,
    offset: &'a str,
    start: &'a str,
    duration: &'a str,
) -> BytesStart<'a> {
    let mut clip = BytesStart::new("asset-clip");
    clip.push_attribute(("name", name));
    clip.push_attribute(("ref", asset_ref));
    clip.push_attribute(("offset", offset));
    clip.push_attribute(("start", start));
    clip.push_attribute(("duration", duration));
    clip.push_attribute(("format", FORMAT_ID));
    clip.push_attribute(("tcFormat", "NDF"));
    clip.push_attribute(("srcEnable", "video"));
    clip.push_attribute(("enabled", "1"));
    clip
}

fn write_spine_video_clip_start(
    writer: &mut Writer<Vec<u8>>,
    name: &str,
    asset_ref: &str,
    offset: &str,
    start: &str,
    duration: &str,
) -> Result<()> {
    let clip = build_spine_video_clip_tag(name, asset_ref, offset, start, duration);
    write_event(writer, Event::Start(clip))
}

fn write_spine_video_clip_empty(
    writer: &mut Writer<Vec<u8>>,
    name: &str,
    asset_ref: &str,
    offset: &str,
    start: &str,
    duration: &str,
) -> Result<()> {
    let clip = build_spine_video_clip_tag(name, asset_ref, offset, start, duration);
    write_event(writer, Event::Empty(clip))
}

#[allow(clippy::too_many_arguments)]
fn write_detached_audio_clip(
    writer: &mut Writer<Vec<u8>>,
    name: &str,
    asset_ref: &str,
    lane: &str,
    offset: &str,
    start: &str,
    duration: &str,
    volume_amount: &str,
    fade_in: &str,
    fade_out: &str,
) -> Result<()> {
    let mut clip = BytesStart::new("asset-clip");
    clip.push_attribute(("name", name));
    clip.push_attribute(("ref", asset_ref));
    clip.push_attribute(("lane", lane));
    clip.push_attribute(("offset", offset));
    clip.push_attribute(("start", start));
    clip.push_attribute(("duration", duration));
    clip.push_attribute(("format", FORMAT_ID));
    clip.push_attribute(("tcFormat", "NDF"));
    clip.push_attribute(("srcEnable", "audio"));
    clip.push_attribute(("audioRole", "dialogue"));
    clip.push_attribute(("enabled", "1"));
    write_event(writer, Event::Start(clip))?;

    let mut vol = BytesStart::new("adjust-volume");
    vol.push_attribute(("amount", volume_amount));
    write_event(writer, Event::Empty(vol))?;

    write_fade(writer, "fadeIn", fade_in)?;
    write_fade(writer, "fadeOut", fade_out)?;

    write_event(writer, Event::End(BytesEnd::new("asset-clip")))
}

fn write_keyframed_music_clip(
    writer: &mut Writer<Vec<u8>>,
    name: &str,
    asset_ref: &str,
) -> Result<()> {
    let mut clip = BytesStart::new("asset-clip");
    clip.push_attribute(("name", name));
    clip.push_attribute(("ref", asset_ref));
    clip.push_attribute(("lane", "-2"));
    clip.push_attribute(("offset", "0s"));
    clip.push_attribute(("start", "0s"));
    clip.push_attribute(("duration", SEQUENCE_DURATION));
    clip.push_attribute(("tcFormat", "NDF"));
    clip.push_attribute(("srcEnable", "audio"));
    clip.push_attribute(("audioRole", "music"));
    clip.push_attribute(("enabled", "1"));
    write_event(writer, Event::Start(clip))?;

    let mut vol = BytesStart::new("adjust-volume");
    vol.push_attribute(("amount", "-6.0dB"));
    write_event(writer, Event::Start(vol))?;

    let mut param = BytesStart::new("param");
    param.push_attribute(("name", "volume"));
    param.push_attribute(("value", "-6.0dB"));
    write_event(writer, Event::Start(param))?;

    write_event(writer, Event::Start(BytesStart::new("keyframeAnimation")))?;

    let keyframes = [
        ("0s", "-6.0dB"),
        ("7/2s", "-6.0dB"),
        ("4s", "-18.0dB"),
        ("8s", "-18.0dB"),
        ("17/2s", "-6.0dB"),
        ("12s", "-6.0dB"),
    ];
    for (time, value) in keyframes {
        let mut kf = BytesStart::new("keyframe");
        kf.push_attribute(("time", time));
        kf.push_attribute(("value", value));
        write_event(writer, Event::Empty(kf))?;
    }

    write_event(writer, Event::End(BytesEnd::new("keyframeAnimation")))?;
    write_event(writer, Event::End(BytesEnd::new("param")))?;
    write_event(writer, Event::End(BytesEnd::new("adjust-volume")))?;

    write_fade(writer, "fadeIn", FADE_1_SEC)?;
    write_fade(writer, "fadeOut", FADE_1_SEC)?;

    write_event(writer, Event::End(BytesEnd::new("asset-clip")))
}

#[allow(clippy::too_many_arguments)]
fn write_segmented_music_clip(
    writer: &mut Writer<Vec<u8>>,
    name: &str,
    asset_ref: &str,
    offset: &str,
    start: &str,
    duration: &str,
    volume_amount: &str,
    fade_in: &str,
    fade_out: &str,
) -> Result<()> {
    let mut clip = BytesStart::new("asset-clip");
    clip.push_attribute(("name", name));
    clip.push_attribute(("ref", asset_ref));
    clip.push_attribute(("lane", "-2"));
    clip.push_attribute(("offset", offset));
    clip.push_attribute(("start", start));
    clip.push_attribute(("duration", duration));
    clip.push_attribute(("tcFormat", "NDF"));
    clip.push_attribute(("srcEnable", "audio"));
    clip.push_attribute(("audioRole", "music"));
    clip.push_attribute(("enabled", "1"));
    write_event(writer, Event::Start(clip))?;

    let mut vol = BytesStart::new("adjust-volume");
    vol.push_attribute(("amount", volume_amount));
    write_event(writer, Event::Empty(vol))?;

    write_fade(writer, "fadeIn", fade_in)?;
    write_fade(writer, "fadeOut", fade_out)?;

    write_event(writer, Event::End(BytesEnd::new("asset-clip")))
}

fn write_fade(writer: &mut Writer<Vec<u8>>, tag_name: &str, duration: &str) -> Result<()> {
    let mut fade = BytesStart::new(tag_name);
    fade.push_attribute(("duration", duration));
    write_event(writer, Event::Empty(fade))
}

fn write_marker(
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

fn write_event(writer: &mut Writer<Vec<u8>>, event: Event<'_>) -> Result<()> {
    writer
        .write_event(event)
        .map_err(|err| CutError::FcpxmlExport(format!("XML writer error: {err}")))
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use quick_xml::events::Event;
    use quick_xml::Reader;

    use super::{
        generate_resolve21_v2_prototype_fcpxml, generate_resolve21_v2_segmented_fallback_fcpxml,
    };

    fn sample_paths() -> ([PathBuf; 3], PathBuf) {
        (
            [
                PathBuf::from("C:/test/clip_01_intro.mp4"),
                PathBuf::from("C:/test/clip_02_speech_jl.mp4"),
                PathBuf::from("C:/test/clip_03_outro.mp4"),
            ],
            PathBuf::from("C:/test/music_bed.wav"),
        )
    }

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

    #[test]
    fn keyframe_prototype_is_well_formed_and_contains_v2_features() {
        let (clips, music) = sample_paths();
        let xml = generate_resolve21_v2_prototype_fcpxml(&clips, &music)
            .expect("keyframe prototype should generate cleanly");

        assert_well_formed_xml(&xml);

        // Verified V1 Resolve 21 attributes & media-rep
        assert!(xml.contains("<fcpxml version=\"1.9\">"));
        assert!(xml.contains("videoSources=\"1\""));
        assert!(xml.contains("enabled=\"1\""));
        assert!(xml.contains(
            "<media-rep kind=\"original-media\" src=\"file:///C:/test/clip_01_intro.mp4\"/>"
        ));
        assert!(xml.contains(
            "<media-rep kind=\"original-media\" src=\"file:///C:/test/music_bed.wav\"/>"
        ));

        // Detached J/L audio lanes and fades
        assert!(xml.contains("srcEnable=\"video\""));
        assert!(xml.contains("srcEnable=\"audio\""));
        assert!(xml.contains("lane=\"-1\""));
        assert!(xml.contains("offset=\"18/5s\" start=\"3/5s\" duration=\"24/5s\""));
        assert!(xml.contains("<fadeIn duration=\"3/25s\"/>"));
        assert!(xml.contains("<fadeOut duration=\"3/25s\"/>"));

        // Keyframed music ducking on lane -2 + 1s fades
        assert!(xml.contains("lane=\"-2\""));
        assert!(xml.contains("<adjust-volume amount=\"-6.0dB\">"));
        assert!(xml.contains("<param name=\"volume\" value=\"-6.0dB\">"));
        assert!(xml.contains("<keyframeAnimation>"));
        assert!(xml.contains("<keyframe time=\"4s\" value=\"-18.0dB\"/>"));
        assert!(xml.contains("<fadeIn duration=\"1/1s\"/>"));
        assert!(xml.contains("<fadeOut duration=\"1/1s\"/>"));

        // Fallback markers
        assert!(xml.contains(
            "<marker start=\"7/2s\" duration=\"1/25s\" value=\"Ducking Start (-18 dB)\"/>"
        ));
        assert!(xml
            .contains("<marker start=\"3/2s\" duration=\"1/25s\" value=\"Ducking End (-6 dB)\"/>"));
    }

    #[test]
    fn segmented_fallback_is_well_formed_and_splits_music_into_three_segments() {
        let (clips, music) = sample_paths();
        let xml = generate_resolve21_v2_segmented_fallback_fcpxml(&clips, &music)
            .expect("segmented fallback should generate cleanly");

        assert_well_formed_xml(&xml);

        assert!(!xml.contains("<keyframeAnimation>"));
        assert_eq!(xml.matches("lane=\"-2\"").count(), 3);
        assert!(xml.contains("<adjust-volume amount=\"-6.0dB\"/>"));
        assert!(xml.contains("<adjust-volume amount=\"-18.0dB\"/>"));
        assert!(xml.contains("Ducking Start (-18 dB)"));
        assert!(xml.contains("Ducking End (-6 dB)"));
    }
}
