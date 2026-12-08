# AGENDA — Reise-Schnitt-Tool (Version 1)

## Milestones
- [x] **M1 – Projektgerüst & Architektur**: Cargo-Workspace (`cutcore` + `src-tauri`), Tauri 2 + Vue 3 + TypeScript + Pinia + Tailwind/daisyUI (Dark Theme), `tracing`-Logging, Datenmodelle & JSON-Projekt/Cache-Struktur, Sidecar-Konfiguration.
- [x] **M2 – FCPXML-Kern & früher Resolve-21-Test**: Rationale Zeitrechnung, FCPXML-1.9-Exporter & Resolve-FCPXML-Importer, Snapshot-Tests, 3–4-Clip-Beispieldatei für Resolve 21.
- [x] **M3 – Probing, Import & Thumbnails**: `ffprobe`-Wrapper, rekursiver Ordner-Scan, 5 Hover-Thumbnails/Clip, Caching (Pfad + Größe + Änderungsdatum), Fehlertoleranz & Abbrechbarkeit.
- [x] **M4 – Parallele Bild- & Tonanalyse**: `rayon`-Pipeline über `ffmpeg`-Pipes (Schärfe, Belichtung, Verwacklung, Bewegung, Schwarz-/Standbild, Szenenwechsel; RMS-Lautheit, Sprachaktivität, End-Klicks), Scoring & Auto-Aussortierung.
- [x] **M5 – Schnittplanung & Trimming**: *Anfang & Ende säubern* + *Bestes Fenster*, Sprach-Vorlauf & End-Klick-Schutz, O-Ton-Normalisierung, deterministischer `CutPlan` inkl. Tests.
- [x] **M6 – Oberfläche (Vue + daisyUI)**: 4 Ansichten (*Projekt & Import*, *Sichten*, *Schnittregeln*, *Export*), Fortschritts-Events, Abbrechen, deutsche Fehlermeldungen, FFmpeg-LGPL-Hinweis.
- [ ] **M7 – Build, Sidecar-Skript & CI**: Sidecar-Download-Skript (LGPL), `README.md`, GitHub Actions (Windows MSI/NSIS + macOS arm64/x86_64 DMG), vollständige Checks.
