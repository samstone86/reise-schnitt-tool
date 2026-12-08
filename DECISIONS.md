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
