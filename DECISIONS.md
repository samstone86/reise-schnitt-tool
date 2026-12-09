# Architecture Decision Records (DECISIONS.md)

## ADR-001: Cargo Workspace with UI-Independent `cutcore`
- **Status:** Accepted
- **Context:** Analysis, trimming, and FCPXML logic should be reusable outside Tauri (e.g. CLI or server).
- **Decision:** Split Rust code into `crates/cutcore` (pure domain logic, zero Tauri dependency) and `src-tauri` (thin Tauri 2 command/event/sidecar layer).

## ADR-002: V1 Scope Focused on Long Travel Videos (> 1 Hour), No Music / Beat-Sync
- **Status:** Accepted
- **Context:** Real travel videos often exceed 1 hour and keep all good clips in chronological order with original audio (O-Ton).
- **Decision:** Drop music track and beat-sync (`rustfft`, `wavesurfer.js`) from V1. Keep all non-rejected clips chronologically (or in imported Resolve timeline order). Defer music, ducking, and J/L-cuts to V2, while already storing per-window audio loudness, speech activity, and motion amount in V1.

## ADR-003: DaVinci Resolve 21 FCPXML Round-Trip (Import & Export)
- **Status:** Accepted
- **Context:** Users may pre-arrange clips in DaVinci Resolve 21 Free before automated cleaning/trimming and O-Ton normalization.
- **Decision:** Support both recursive folder import and FCPXML timeline import (preserving clip order, existing In/Out bounds, and timeline FPS/resolution). Export frame-accurate FCPXML 1.9 (configurable) with rational times and `<adjust-volume>` for O-Ton normalization.

## ADR-004: Audio-Aware Trimming & O-Ton Normalization in V1
- **Status:** Accepted
- **Context:** Travel footage contains spoken commentary and camera stop-button clicks at clip endings.
- **Decision:** Support two selectable trim modes (`CleanEdges` and `BestWindow`) combined with lightweight spectral Voice Activity Detection (300–3400 Hz) and end-click transient detection. Apply 1.0 s pre-roll before speech detected in the first ~6 s, remove trailing clicks without cutting speech, and normalize O-Ton across clips via FCPXML `<adjust-volume>`.

## ADR-005: Strict LGPL FFmpeg/FFprobe Sidecars
- **Status:** Accepted
- **Context:** App targets Windows 10/11 and macOS (Apple Silicon + Intel) via GitHub Actions.
- **Decision:** Bundle strictly LGPL-licensed `ffmpeg`/`ffprobe` binaries as Tauri sidecars with an in-app LGPL license notice, plus a download/build script for target triples.

## ADR-006: Portrait Clips & Mixed Camera Timestamps
- **Status:** Accepted
- **Context:** Travel footage mixes phones (9:16), drones, action cams, and mirrorless cameras.
- **Decision:** Include portrait clips without forcing FCPXML transform attributes (leave scaling to Resolve) and show a portrait badge in the UI. Sort chronologically by `creation_time` (fallback: file mtime) in V1; defer per-camera timezone offset correction to V2.

## ADR-007: Strict LGPL Hardware-Accelerated H.264 Proxies in V2
- **Status:** Accepted
- **Context:** Smooth in-app scrubbing and Dual-`<video>` playback of high-bitrate 4K/HDR camera footage requires lightweight H.264 proxy files, while the bundled FFmpeg sidecar must remain strictly LGPL-licensed (ADR-005).
- **Decision:** Generate preview proxies using platform-native LGPL-compatible hardware encoders (`h264_mf` on Windows, `h264_videotoolbox` on macOS) with an LGPL-compliant software fallback (never `libx264`), including HDR-to-SDR tone mapping. Proxies are used exclusively for in-app preview; FCPXML exports always reference the original source media.

## ADR-008: Native Rust Audio Peak Arrays on Custom Canvas Timeline Instead of wavesurfer.js
- **Status:** Accepted
- **Context:** V2 introduces an interactive timeline showing 300+ clips alongside audio waveforms, speech regions, and ducking curves at smooth 60 fps scroll and zoom. External waveform widgets such as `wavesurfer.js` add heavy DOM/dependency overhead and synchronize poorly across hundreds of clips.
- **Decision:** Compute and cache compact audio peak arrays (~50 peaks/s) for clips and music tracks directly in `cutcore` (Rust), and render them natively on the custom `<canvas>` timeline for 60 fps synchronization without adding `wavesurfer.js`.

## ADR-009: Thumbnail-Based Visual Similarity & Manual TypeScript Contract Sync
- **Status:** Accepted
- **Context:** V2 diversity rules need visual similarity detection across clips without re-decoding full source videos, and the expanded V2 domain schema must stay aligned between Rust (`cutcore`) and the Vue/TypeScript frontend without introducing heavy codegen tooling.
- **Decision:** Compute RGB histograms and perceptual dHashes directly from the 5 already-cached JPEG thumbnails per clip to avoid extra video decoding. Maintain `src/types/project.ts` manually in sync with `cutcore` models and verify contract consistency via `vue-tsc` in CI.
