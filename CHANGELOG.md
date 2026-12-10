# Changelog

## [Unreleased]

### Added
- Scaffold Milestone 1 desktop app foundation (cutcore, Tauri 2, Vue 3)
- Implement rational time engine, RFC 3986 file:// URL codec, and FCPXML 1.9/1.10/1.11 import/export with Resolve 21 IPC/UI wiring
- Implement recursive folder import, ffprobe metadata parsing, parallel 5-thumbnail generation with caching, and Sichten clip card grid with hover scrubbing
- Implement parallel video/audio FFmpeg pipe analysis, quality scoring, auto-rejection, and analysis IPC/UI integration
- Implement deterministic cut planner, CleanEdges/BestWindow trimming, speech pre-roll & end-click protection, O-Ton normalization, and IPC/UI integration
- Polish Milestone 6 Vue + daisyUI UI across all 4 views with global status/cancel UX, sidecar warning, search, validation, and LGPL notice
- Add Milestone 7 LGPL FFmpeg sidecar scripts, GitHub Actions CI/build workflow, README, and third-party license notices
- Add automatic build version bumping (`scripts/bump-version.mjs`) in GitHub Actions before desktop bundling
- Add custom `leonardo-dark` daisyUI v5 theme, reusable `DESIGN_SYSTEM.md`, colored semantic toggles, and custom timeline resolution inputs with presets (incl. 2.7K DJI & 9:16 portrait)
- Replace navigation tabs with daisyUI `steps` and highlight ready next-step buttons with daisyUI `aura-dual`
- Add Milestone 8 V2 domain models (`schema_version = 2`), V1→V2 project migration, ADRs 007–009, and early DaVinci Resolve 21 V2 FCPXML prototype & test bundle generator
- Add Milestone 9 camera clock-offset sync (`camera_sync.rs`, full-hour suggestion, 2-clip pair alignment, Tauri IPC, `CameraSyncPanel.vue`, and offset-aware chronological sorting)
- Add Milestone 10 LGPL hardware preview proxies (`proxies.rs` with `h264_mf`/`h264_videotoolbox`/`libopenh264`/`mpeg4` and HDR→SDR tonemapping), cached audio peak arrays (`peaks.rs`), audio-only duration probing, and Tauri/Pinia IPC (`generate_proxies`, `get_clip_peaks`, `import_music_files`)
- Add Milestone 11 DPR-sharp `<canvas>` timeline (`TimelineCanvas.vue`), dual-`<video>` ping-pong & Web Audio playback engine (`playbackEngine.ts` with J/K/L shuttle and ducking curve), and Step 4 (`Timeline & Musik`, `TimelineView.vue`) in the 5-step navigation shell
- Add Milestone 12 interactive timeline editing (Trim, Slip, Reorder, J/L-cut audio drag, extensible `SnapSource` snapping with Alt-bypass), central Pinia Command-Pattern Undo/Redo (`timelineHistoryStore.ts`), lock-preserving cut plan recalculation (`recalculate_preserving_locked`, `save_cut_plan`, `recalculate_cut_plan`), alternatives sidebar, Sichten clip insertion, and Vitest unit tests in CI
- Add Milestone 13 thumbnail visual similarity (`analysis/similarity.rs`: 3×8 RGB histogram + 64-bit dHash cached in `ClipAnalysis`), weighted variety planner (`planner/variety.rs`: GPS/time location clustering, burst thinning, camera/location streak limit, motion alternation, drone/wide opener, 3 presets), Tauri auto-signature population, and variety UI controls + skip/move reason badges in `RulesView.vue`, `ReviewView.vue`, and `TimelineView.vue`
- Add Milestone 14 J/L-cuts, music track sequencing, and automatic ducking (`planner/audio_mix.rs`: speech/atmo J/L offsets with source-bound & neighbor-speech clamping, anti-click fades, non-speech clip attenuation, multi-track crossfade sequencing, smooth ducking keyframes + gap bridging + Resolve segmented/marker fallbacks), `update_music_tracks` Tauri IPC & Pinia store action, J/L & ducking controls in `RulesView.vue`, per-track music management & per-cut J/L editor in `TimelineView.vue`, crossfade-aware `playbackEngine.ts`, and Vitest ducking curve tests
- Add Milestone 15 extended FCPXML 1.9 V2 export (`export_fcpxml_v2` / `export_fcpxml_v2_to_file` with detached `lane="-1"` J/L-cut dialogue audio + `<fadeIn>`/`<fadeOut>`, `lane="-2"` music bed supporting `Keyframes`, `Segmented`, and `MarkersOnly` Resolve 21 fallback modes + `<marker>` cues, 300-clip benchmark test, `update_export_options` Tauri IPC & Pinia store action, Resolve 21 export options UI in `ExportView.vue`, and updated Version 2 `README.md` / `AGENDA.md`)

### Changed
- Rebrand application, identifiers, icons, CI artifacts, and documentation to **Leonardo PreCut** with a new custom app logo
- Name project files `project-<Projektname>.json` (with backward-compatible support for legacy `project.json` and direct `.json` file picker)
- Polish UI/UX across all 5 views (`main.css`, `App.vue`, `ImportView.vue`, `ReviewView.vue`, `ClipCard.vue`, `RulesView.vue`, `TimelineView.vue`, `ExportView.vue`): fix `ImportView` open-project flex-grow gap & collapsible project switcher, improve step-circle & input border contrast, add sticky single-CTA action bar & disabled dimming in `RulesView`, enlarge `TimelineView` toolbar/music targets (`btn-sm`) with global/clip grouping, and harden responsive `App` stepper & `ExportView` stats

### Fixed
- Fix Trimm-Modus select/fieldset horizontal overflow caused by non-wrapping daisyUI `.label` hint text in `RulesView.vue` and `ImportView.vue`
- Apply rustfmt formatting across Rust workspace to satisfy CI formatting checks
- Fix rustfmt formatting in Milestone 13–15 Rust modules (`similarity.rs`, `variety.rs`, `audio_mix.rs`, `export.rs`, `src-tauri/src/lib.rs`)
- Fix Tauri 2 macro re-export collision (`E0255`) by making `save_cut_plan` and `recalculate_cut_plan` crate-private in `src-tauri/src/lib.rs`
- Fix UI freeze when toggling options in `5. Export` (and saving cut plans) on large 200+ clip projects: return only `ExportOptions` / `()` instead of the full multi-megabyte `ProjectFile` over Tauri IPC, offload `project_store::save_project` to `tokio::task::spawn_blocking`, coalesce rapid toggle saves in `projectStore.ts`, and skip redundant post-export full-project reloads
- Fix byte iteration in FNV-1a clip hash and remove unused workspace dependency `anyhow`
- Resolve all Clippy warnings across `cutcore` library and tests
- Fix cross-platform Windows path display name extraction in FCPXML export and strengthen overexposure score penalty
- Use built-in `tar` instead of `powershell Expand-Archive` for Windows FFmpeg sidecar ZIP extraction to avoid PowerShell 5/7 `PSModulePath` conflicts
- Add generated Tauri desktop icons (`icon.ico`, `icon.icns`, PNG sizes) and update bundle identifier to `de.reiseschnitt.tool`
- Emit `<media-rep>` and `videoSources="1"` in FCPXML 1.9+, add `format`/`enabled` on `<asset-clip>`, and extract/apply embedded SMPTE start timecode from `ffprobe` for DaVinci Resolve 21 compatibility
- Auto-refresh stale legacy clip probe metadata (embedded SMPTE timecodes) before FCPXML export and check all stream tags for timecode
- Use `tmcd` stream frame rate (e.g. `30000/1001` in 59.94fps DJI clips) for exact SMPTE start timecodes and prefer video stream duration over container duration to eliminate offline boundary frames in DaVinci Resolve
- Apply `rustfmt` formatting fixes across `camera_sync.rs`, `v2_prototype.rs`, and `project_store.rs` to satisfy CI formatting checks
- Apply `rustfmt` formatting fixes in `peaks.rs` and `proxies.rs` and document exact `rustfmt` heuristics in `AGENTS.md`
