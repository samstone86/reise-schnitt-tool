# AGENDA — Leonardo PreCut

## Version 1 (Abgeschlossen)
- [x] **M1 – Projektgerüst & Architektur**: Cargo-Workspace (`cutcore` + `src-tauri`), Tauri 2 + Vue 3 + TypeScript + Pinia + Tailwind/daisyUI (Dark Theme), `tracing`-Logging, Datenmodelle & JSON-Projekt/Cache-Struktur, Sidecar-Konfiguration.
- [x] **M2 – FCPXML-Kern & früher Resolve-21-Test**: Rationale Zeitrechnung, FCPXML-1.9-Exporter & Resolve-FCPXML-Importer, Snapshot-Tests, 3–4-Clip-Beispieldatei für Resolve 21.
- [x] **M3 – Probing, Import & Thumbnails**: `ffprobe`-Wrapper, rekursiver Ordner-Scan, 5 Hover-Thumbnails/Clip, Caching (Pfad + Größe + Änderungsdatum), Fehlertoleranz & Abbrechbarkeit.
- [x] **M4 – Parallele Bild- & Tonanalyse**: `rayon`-Pipeline über `ffmpeg`-Pipes (Schärfe, Belichtung, Verwacklung, Bewegung, Schwarz-/Standbild, Szenenwechsel; RMS-Lautheit, Sprachaktivität, End-Klicks), Scoring & Auto-Aussortierung.
- [x] **M5 – Schnittplanung & Trimming**: *Anfang & Ende säubern* + *Bestes Fenster*, Sprach-Vorlauf & End-Klick-Schutz, O-Ton-Normalisierung, deterministischer `CutPlan` inkl. Tests.
- [x] **M6 – Oberfläche (Vue + daisyUI)**: 4 Ansichten (*Projekt & Import*, *Sichten*, *Schnittregeln*, *Export*), Fortschritts-Events, Abbrechen, deutsche Fehlermeldungen, FFmpeg-LGPL-Hinweis.
- [x] **M7 – Build, Sidecar-Skript & CI**: Sidecar-Download-Skript (LGPL), `README.md`, GitHub Actions (Windows MSI/NSIS + macOS arm64/x86_64 DMG), vollständige Checks.

## Version 2
- [x] **M8 – Schema-Migration (V1 → V2) & Früher Resolve-21-FCPXML-Test**: V2-Datenmodelle (`schema_version = 2`), abwärtskompatible V1-Migration, früher Resolve-21-Test für J/L-Cuts, Musik-Lane, Keyframes, Fades & Fallbacks.
- [x] **M9 – Kamera-Zeitversatz-Korrektur**: Kamera-Erkennung (Hersteller/Modell), `±HH:MM:SS`-Offset pro Projekt, Vollstunden-Vorschlag, 2-Clips-gleichzeitig-Abgleich, chronologische Sortierung.
- [x] **M10 – LGPL-Hardware-Proxies & Audio-Peak-Arrays**: LGPL-konforme Hardware-H.264-Proxies (`h264_mf` / `h264_videotoolbox` + Software-Fallback, HDR→SDR), gecachte Audio-Peaks (~50 Peaks/s) für Clips & Musik.
- [x] **M11 – Canvas-Timeline & Dual-Video-Wiedergabe**: `<canvas>`-Timeline (300+ Clips, Zoom/Scroll/Playhead, Thumbnails, Audio-Peaks, Sprachmarkierung, Ducking-Kurve), Dual-`<video>` + Web Audio API, J/K/L/Leertaste.
- [ ] **M12 – Interaktive Schnittbearbeitung & Undo/Redo**: Trim + erweiterbares Snapping, Slip, Drag-Reorder, Austauschen/Einfügen/Entfernen, Sperren + *Neu berechnen*, zentrales Command-Pattern Undo/Redo + Vitest.
- [ ] **M13 – Abwechslungsregeln & Thumbnail-Ähnlichkeit**: RGB-Histogramm + dHash aus den 5 gecachten Thumbnails, Kamera-/GPS-Clustering, Ruhe/Bewegung-Wechsel, Serien-Ausdünnung, Ortswechsel-Einstieg, 3 Presets.
- [ ] **M14 – J/L-Cuts, Musikspur & Automatisches Ducking**: Globale & per-Schnitt J/L-Cuts mit Sprachschutz, Anti-Klick-Fades, mehrere Musikdateien mit Crossfade, Ducking-Rampen & Lücken-Überbrückung.
- [ ] **M15 – Erweiterter FCPXML-Export, Fallbacks & Abnahme**: J/L-Lanes, Musikspur, Keyframes/Fades, Segment-Fallback + FCPXML-`<marker>`, Export-Optionen, `< 2 s`-Performance bei 300 Clips, CI & Doku.
