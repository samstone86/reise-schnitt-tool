#!/usr/bin/env node
/**
 * Generates a local DaVinci Resolve 21 Free V2 FCPXML test bundle under
 * `samples/resolve21_v2_test/`:
 * - clip_01_intro.mp4 (6s, 1920x1080, 25fps H.264/AAC, blue + 440 Hz tone)
 * - clip_02_speech_jl.mp4 (6s, 1920x1080, 25fps H.264/AAC, green + 660 Hz tone)
 * - clip_03_outro.mp4 (6s, 1920x1080, 25fps H.264/AAC, amber + 880 Hz tone)
 * - music_bed.wav (15s, 48kHz stereo PCM warm 220+330 Hz pad)
 * - leonardo_v2_keyframes_test.fcpxml (FCPXML 1.9 with J/L lanes, fades, keyframe ducking, markers)
 * - leonardo_v2_segmented_fallback_test.fcpxml (FCPXML 1.9 with 3-segment static-gain music ducking)
 *
 * Usage:
 *   node scripts/generate-resolve21-v2-test.mjs
 */

import { spawn } from 'node:child_process';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..');
const OUTPUT_DIR = path.join(REPO_ROOT, 'samples', 'resolve21_v2_test');

const CLIP_SPECS = [
  {
    fileName: 'clip_01_intro.mp4',
    name: 'clip_01_intro',
    bgColor: '0x1B3B6F',
    accentColor: '0x4EA8DE',
    barX: 120,
    toneHz: 440,
  },
  {
    fileName: 'clip_02_speech_jl.mp4',
    name: 'clip_02_speech_jl',
    bgColor: '0x1B4332',
    accentColor: '0x52B788',
    barX: 760,
    toneHz: 660,
  },
  {
    fileName: 'clip_03_outro.mp4',
    name: 'clip_03_outro',
    bgColor: '0x7F3F00',
    accentColor: '0xF4A261',
    barX: 1400,
    toneHz: 880,
  },
];

const MUSIC_FILE_NAME = 'music_bed.wav';
const MUSIC_NAME = 'music_bed';

/**
 * Escapes XML attribute values safely.
 * @param {string} value
 * @returns {string}
 */
function escapeXmlAttr(value) {
  return value
    .replaceAll('&', '&amp;')
    .replaceAll('"', '&quot;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;');
}

/**
 * Converts an absolute local file path to an RFC 3986 `file:///` URL.
 * @param {string} filePath
 * @returns {string}
 */
function toRfc3986FileUrl(filePath) {
  return pathToFileURL(path.resolve(filePath)).href;
}

/**
 * Runs an `ffmpeg` command and rejects with stderr on non-zero exit.
 * @param {string[]} args
 * @returns {Promise<void>}
 */
function runFfmpeg(args) {
  return new Promise((resolve, reject) => {
    const child = spawn('ffmpeg', args, {
      stdio: ['ignore', 'ignore', 'pipe'],
      windowsHide: true,
    });

    let stderr = '';
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });

    child.on('error', (err) => {
      reject(new Error(`Failed to spawn ffmpeg: ${err.message}`));
    });

    child.on('close', (code) => {
      if (code === 0) {
        resolve();
      } else {
        reject(new Error(`ffmpeg exited with code ${code}:\n${stderr.trim()}`));
      }
    });
  });
}

/**
 * Generates a 6-second 1920x1080 25fps H.264/AAC test clip with distinct color bars and audio tone.
 * @param {(typeof CLIP_SPECS)[number]} spec
 * @param {string} outputPath
 */
async function generateVideoClip(spec, outputPath) {
  const videoFilter = [
    `color=c=${spec.bgColor}:s=1920x1080:r=25:d=6`,
    `drawbox=x=${spec.barX}:y=180:w=400:h=720:color=${spec.accentColor}:t=fill`,
    'drawbox=x=0:y=960:w=1920:h=120:color=0xFFFFFF@0.25:t=fill',
  ].join(',');

  const audioFilter = `sine=frequency=${spec.toneHz}:sample_rate=48000:duration=6,volume=0.25,aformat=channel_layouts=stereo`;

  await runFfmpeg([
    '-y',
    '-hide_banner',
    '-loglevel',
    'error',
    '-f',
    'lavfi',
    '-i',
    videoFilter,
    '-f',
    'lavfi',
    '-i',
    audioFilter,
    '-c:v',
    'libx264',
    '-preset',
    'veryfast',
    '-pix_fmt',
    'yuv420p',
    '-r',
    '25',
    '-g',
    '25',
    '-c:a',
    'aac',
    '-b:a',
    '192k',
    '-ar',
    '48000',
    '-ac',
    '2',
    '-movflags',
    '+faststart',
    '-shortest',
    outputPath,
  ]);
}

/**
 * Generates a 15-second 48kHz stereo WAV music bed (warm 220 Hz + 330 Hz fifth chord).
 * @param {string} outputPath
 */
async function generateMusicBed(outputPath) {
  const filterComplex = [
    'sine=frequency=220:sample_rate=48000:duration=15[a]',
    'sine=frequency=330:sample_rate=48000:duration=15[b]',
    '[a][b]amix=inputs=2:normalize=0,volume=0.18,aformat=channel_layouts=stereo[out]',
  ].join(';');

  await runFfmpeg([
    '-y',
    '-hide_banner',
    '-loglevel',
    'error',
    '-filter_complex',
    filterComplex,
    '-map',
    '[out]',
    '-c:a',
    'pcm_s16le',
    '-ar',
    '48000',
    '-ac',
    '2',
    outputPath,
  ]);
}

/**
 * Builds the FCPXML 1.9 prototype document matching `crates/cutcore/src/fcpxml/v2_prototype.rs`.
 * @param {Array<{ name: string, url: string }>} clips
 * @param {{ name: string, url: string }} music
 * @param {'keyframes' | 'segmented'} mode
 * @returns {string}
 */
function buildV2PrototypeFcpxml(clips, music, mode) {
  const projectName =
    mode === 'keyframes'
      ? 'Leonardo V2 Resolve 21 Keyframes Prototype'
      : 'Leonardo V2 Resolve 21 Segmented Fallback Prototype';

  const clip1MusicBlock =
    mode === 'keyframes'
      ? `                        <asset-clip name="${escapeXmlAttr(music.name)}" ref="r5" lane="-2" offset="0s" start="0s" duration="12s" tcFormat="NDF" srcEnable="audio" audioRole="music" enabled="1">
                            <adjust-volume amount="-6.0dB">
                                <param name="volume" value="-6.0dB">
                                    <keyframeAnimation>
                                        <keyframe time="0s" value="-6.0dB"/>
                                        <keyframe time="7/2s" value="-6.0dB"/>
                                        <keyframe time="4s" value="-18.0dB"/>
                                        <keyframe time="8s" value="-18.0dB"/>
                                        <keyframe time="17/2s" value="-6.0dB"/>
                                        <keyframe time="12s" value="-6.0dB"/>
                                    </keyframeAnimation>
                                </param>
                            </adjust-volume>
                            <fadeIn duration="1/1s"/>
                            <fadeOut duration="1/1s"/>
                        </asset-clip>`
      : `                        <asset-clip name="${escapeXmlAttr(`${music.name} (Seg 1 -6dB)`)}" ref="r5" lane="-2" offset="0s" start="0s" duration="7/2s" tcFormat="NDF" srcEnable="audio" audioRole="music" enabled="1">
                            <adjust-volume amount="-6.0dB"/>
                            <fadeIn duration="1/1s"/>
                            <fadeOut duration="3/25s"/>
                        </asset-clip>
                        <asset-clip name="${escapeXmlAttr(`${music.name} (Seg 2 -18dB)`)}" ref="r5" lane="-2" offset="7/2s" start="7/2s" duration="5s" tcFormat="NDF" srcEnable="audio" audioRole="music" enabled="1">
                            <adjust-volume amount="-18.0dB"/>
                            <fadeIn duration="3/25s"/>
                            <fadeOut duration="3/25s"/>
                        </asset-clip>`;

  const clip3MusicBlock =
    mode === 'segmented'
      ? `\n                        <asset-clip name="${escapeXmlAttr(`${music.name} (Seg 3 -6dB)`)}" ref="r5" lane="-2" offset="3/2s" start="17/2s" duration="7/2s" tcFormat="NDF" srcEnable="audio" audioRole="music" enabled="1">
                            <adjust-volume amount="-6.0dB"/>
                            <fadeIn duration="3/25s"/>
                            <fadeOut duration="1/1s"/>
                        </asset-clip>`
      : '';

  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE fcpxml>
<fcpxml version="1.9">
    <resources>
        <format id="r1" name="FFVideoFormat1080p25" frameDuration="1/25s" width="1920" height="1080" colorSpace="1-1-1 (Rec. 709)"/>
        <asset id="r2" name="${escapeXmlAttr(clips[0].name)}" start="0s" duration="6s" hasVideo="1" videoSources="1" format="r1" hasAudio="1" audioSources="1" audioChannels="2" audioRate="48000">
            <media-rep kind="original-media" src="${escapeXmlAttr(clips[0].url)}"/>
        </asset>
        <asset id="r3" name="${escapeXmlAttr(clips[1].name)}" start="0s" duration="6s" hasVideo="1" videoSources="1" format="r1" hasAudio="1" audioSources="1" audioChannels="2" audioRate="48000">
            <media-rep kind="original-media" src="${escapeXmlAttr(clips[1].url)}"/>
        </asset>
        <asset id="r4" name="${escapeXmlAttr(clips[2].name)}" start="0s" duration="6s" hasVideo="1" videoSources="1" format="r1" hasAudio="1" audioSources="1" audioChannels="2" audioRate="48000">
            <media-rep kind="original-media" src="${escapeXmlAttr(clips[2].url)}"/>
        </asset>
        <asset id="r5" name="${escapeXmlAttr(music.name)}" start="0s" duration="15s" hasAudio="1" audioSources="1" audioChannels="2" audioRate="48000">
            <media-rep kind="original-media" src="${escapeXmlAttr(music.url)}"/>
        </asset>
    </resources>
    <library>
        <event name="${escapeXmlAttr(projectName)}">
            <project name="${escapeXmlAttr(projectName)}">
                <sequence format="r1" duration="12s" tcStart="0s" tcFormat="NDF">
                    <spine>
                        <asset-clip name="${escapeXmlAttr(clips[0].name)}" ref="r2" offset="0s" start="0s" duration="4s" format="r1" tcFormat="NDF" srcEnable="video" enabled="1">
                            <asset-clip name="${escapeXmlAttr(`${clips[0].name} (Audio)`)}" ref="r2" lane="-1" offset="0s" start="0s" duration="18/5s" format="r1" tcFormat="NDF" srcEnable="audio" audioRole="dialogue" enabled="1">
                                <adjust-volume amount="0.0dB"/>
                                <fadeIn duration="3/25s"/>
                                <fadeOut duration="3/25s"/>
                            </asset-clip>
                            <asset-clip name="${escapeXmlAttr(`${clips[1].name} (J/L Audio)`)}" ref="r3" lane="-1" offset="18/5s" start="3/5s" duration="24/5s" format="r1" tcFormat="NDF" srcEnable="audio" audioRole="dialogue" enabled="1">
                                <adjust-volume amount="0.0dB"/>
                                <fadeIn duration="3/25s"/>
                                <fadeOut duration="3/25s"/>
                            </asset-clip>
${clip1MusicBlock}
                            <marker start="7/2s" duration="1/25s" value="Ducking Start (-18 dB)"/>
                        </asset-clip>
                        <asset-clip name="${escapeXmlAttr(clips[1].name)}" ref="r3" offset="4s" start="1s" duration="4s" format="r1" tcFormat="NDF" srcEnable="video" enabled="1"/>
                        <asset-clip name="${escapeXmlAttr(clips[2].name)}" ref="r4" offset="8s" start="1s" duration="4s" format="r1" tcFormat="NDF" srcEnable="video" enabled="1">
                            <asset-clip name="${escapeXmlAttr(`${clips[2].name} (Audio)`)}" ref="r4" lane="-1" offset="7/5s" start="7/5s" duration="18/5s" format="r1" tcFormat="NDF" srcEnable="audio" audioRole="dialogue" enabled="1">
                                <adjust-volume amount="0.0dB"/>
                                <fadeIn duration="3/25s"/>
                                <fadeOut duration="3/25s"/>
                            </asset-clip>${clip3MusicBlock}
                            <marker start="3/2s" duration="1/25s" value="Ducking End (-6 dB)"/>
                        </asset-clip>
                    </spine>
                </sequence>
            </project>
        </event>
    </library>
</fcpxml>
`;
}

async function main() {
  await mkdir(OUTPUT_DIR, { recursive: true });

  const clipEntries = [];
  for (const spec of CLIP_SPECS) {
    const filePath = path.join(OUTPUT_DIR, spec.fileName);
    console.log(`Generating ${spec.fileName}...`);
    await generateVideoClip(spec, filePath);
    clipEntries.push({
      name: spec.name,
      url: toRfc3986FileUrl(filePath),
    });
  }

  const musicPath = path.join(OUTPUT_DIR, MUSIC_FILE_NAME);
  console.log(`Generating ${MUSIC_FILE_NAME}...`);
  await generateMusicBed(musicPath);
  const musicEntry = {
    name: MUSIC_NAME,
    url: toRfc3986FileUrl(musicPath),
  };

  const keyframesPath = path.join(OUTPUT_DIR, 'leonardo_v2_keyframes_test.fcpxml');
  const segmentedPath = path.join(OUTPUT_DIR, 'leonardo_v2_segmented_fallback_test.fcpxml');

  await writeFile(
    keyframesPath,
    buildV2PrototypeFcpxml(clipEntries, musicEntry, 'keyframes'),
    'utf8',
  );
  await writeFile(
    segmentedPath,
    buildV2PrototypeFcpxml(clipEntries, musicEntry, 'segmented'),
    'utf8',
  );

  console.log('\nResolve 21 V2 test bundle generated successfully:');
  console.log(`  - ${keyframesPath}`);
  console.log(`  - ${segmentedPath}`);
}

main().catch((err) => {
  console.error(err instanceof Error ? err.message : String(err));
  process.exit(1);
});
