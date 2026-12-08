# Reise-Schnitt-Tool (Version 1)

Lokale Offline-Desktop-Anwendung zur automatisierten Vorsortierung großer Reisevideo-Projekte (> 1 Stunde Gesamtlänge) mit framegenauem **FCPXML-1.9-Export für DaVinci Resolve 21 Free**.

Entwickelt mit **Tauri 2**, **Rust**, **Vue 3**, **TypeScript**, **Pinia** sowie **Tailwind CSS / daisyUI** im Dark Theme. Alle Medien werden vollständig lokal verarbeitet — ohne Cloud-Upload und ohne Internetverbindung zur Laufzeit.

---

## Funktionsumfang (Version 1)

- **Ordner- & DaVinci-Resolve-FCPXML-Import**
  - Rekursiver Scan von Videoordnern mit chronologischer Sortierung nach `creation_time` (Fallback: Änderungsdatum der Datei).
  - Direkter Import bestehender **DaVinci-Resolve-FCPXML-Timelines** unter Erhalt von Clip-Reihenfolge, gesetzten In-/Out-Grenzen sowie Timeline-Framerate und -Auflösung.
- **Sichtung & 5 Hover-Thumbnails mit Caching**
  - Pro Clip werden 5 Vorschaubilder (Hover-Scrubbing) erzeugt und persistent zwischengespeichert (Cache-Schlüssel aus Dateipfad, Dateigröße und Änderungsdatum).
  - Such- und Filterfunktionen, manuelle Entscheidungen (*Behalten*, *Aussortieren*, *Wieder aufnehmen*), Fehlertoleranz bei defekten Dateien sowie jederzeit abbrechbare Hintergrundjobs.
- **Parallele Bild- & Tonanalyse**
  - Multi-Core-Verarbeitung (`rayon`) über `ffmpeg`-Pipes für Schärfe, Belichtung, Verwacklung, Bewegung, Schwarz-/Standbilder und Szenenwechsel.
  - Parallele Audioanalyse für RMS-Lautheit, spektrale Sprachaktivität (300–3400 Hz) und End-Klick-Transienten.
  - Automatisches Qualitäts-Scoring und konfigurierbare Auto-Aussortierung.
- **Schnittplanung & Audio-bewusstes Trimming**
  - Zwei wählbare Trimming-Modi: **Anfang & Ende säubern** (`CleanEdges`) und **Bestes Fenster** (`BestWindow`) mit konfigurierbaren Min./Max.-Cliplängen.
  - **Sprach-Vorlauf**: Bei erkannter Sprache in den ersten ca. 6 Sekunden wird automatisch ein Vorlauf von 1,0 s vor dem Sprachbeginn eingehalten.
  - **End-Klick-Schutz**: Typische Stop-Tasten-Klicks am Clip-Ende werden gekürzt, ohne gesprochene Kommentare abzuschneiden.
- **O-Ton-Normalisierung per `<adjust-volume>`**
  - Angleichung der O-Ton-Lautheit über alle exportierten Clips hinweg direkt als nicht-destruktive FCPXML-`<adjust-volume>`-Werte.
- **9:16-Hochformat-Unterstützung**
  - Hochformat-Clips (z. B. Smartphone-Aufnahmen) werden in der Oberfläche mit einem **Hochformat-Badge** markiert und ohne erzwungene FCPXML-Transformation exportiert, sodass die Skalierung sauber in DaVinci Resolve gesteuert werden kann.
- **Bewusste Abgrenzung in Version 1**
  - In V1 gibt es **bewusst keinen Musik-Track, keinen Beat-Sync, kein Audio-Ducking und keine J-/L-Cuts**. Der Fokus liegt auf langen, chronologischen Reisevideos mit erhaltenem O-Ton (diese Funktionen sind für V2 vorgesehen).

---

## Architektur-Überblick

Das Projekt ist als Cargo-Workspace mit klarer Trennung von Domain-Logik und Desktop-UI aufgebaut:

- `crates/cutcore/` — Reine, UI-unabhängige Rust-Bibliothek für Probing, Analyse, Trimming, Schnittplanung, FCPXML-1.9-Import/-Export und Caching.
- `src-tauri/` — Dünne Tauri-2-Desktop-Schicht für IPC-Commands, Fortschritts-Events, Sidecar-Auflösung (`ffmpeg`/`ffprobe`) und `tracing`-Logging.
- `src/` — Vue-3-Frontend (TypeScript, Pinia, Tailwind CSS v4, daisyUI v5 Dark Theme) mit 4 geführten Ansichten:
  1. **Projekt & Import**
  2. **Sichten**
  3. **Schnittregeln**
  4. **Export**

---

## Voraussetzungen

- **Node.js 20+** (empfohlen: Node.js 22 LTS) inkl. `npm`
- **Rust & Cargo** (aktuelle `stable`-Toolchain via [rustup.rs](https://rustup.rs))
- **Windows 10 / 11**: Visual Studio C++ Build Tools (MSVC) sowie Microsoft Edge WebView2 Runtime
- **macOS (Apple Silicon / Intel)**: Xcode Command Line Tools (`xcode-select --install`)
- **Linux (nur für lokale Entwicklung / CI-Checks)**: Tauri-2-Systempakete (`libwebkit2gtk-4.1-dev`, `libappindicator3-dev`, `librsvg2-dev`, `patchelf`, `libssl-dev`, `pkg-config`)

---

## Schnellstart & Sidecar-Einrichtung

### 1. Abhängigkeiten installieren

```bash
npm install
```

### 2. LGPL-FFmpeg/FFprobe-Sidecars bereitstellen

```bash
npm run fetch:sidecars
```

Das Skript (`scripts/fetch-ffmpeg-sidecars.mjs`) erkennt automatisch das Host-Target-Triple und legt die Binaries unter `src-tauri/binaries/` im von Tauri erwarteten Namensschema (`ffmpeg-<target-triple>[.exe]` und `ffprobe-<target-triple>[.exe]`) ab:

- **Windows (`x86_64-pc-windows-msvc`)**: Lädt einen strikt LGPL-lizenzierten BtbN-Build herunter und extrahiert `ffmpeg.exe` sowie `ffprobe.exe`.
- **macOS (`aarch64-apple-darwin`, `x86_64-apple-darwin`)**: Delegiert an `scripts/build-ffmpeg-lgpl-macos.sh` und kompiliert `ffmpeg` und `ffprobe` direkt aus dem offiziellen FFmpeg-Quellcode mit `--disable-gpl --disable-nonfree`.
- **LGPL-Verifikation**: Auf passenden Host-Systemen prüft das Skript die Ausgabe von `-version` und bricht mit einem Fehler ab, falls `--enable-gpl` oder `--enable-nonfree` enthalten ist.

Optionale Flags:

```bash
# Explizites Target angeben oder bestehende Binaries überschreiben
node scripts/fetch-ffmpeg-sidecars.mjs --target x86_64-pc-windows-msvc --force

# Nur bestehende Sidecars auf gültige LGPL-Konfiguration prüfen
node scripts/fetch-ffmpeg-sidecars.mjs --verify-only

# Platzhalter-Dateien für reine Rust-Checks (ohne Medienverarbeitung) erzeugen
node scripts/fetch-ffmpeg-sidecars.mjs --placeholder
```

> **Hinweis zur Binary-Auflösung:** Zur Laufzeit sucht die Anwendung `ffmpeg` und `ffprobe` zuerst in den gebündelten Tauri-Sidecar-Verzeichnissen (neben der ausführbaren Datei bzw. im Ressourcenordner `binaries/`) und fällt andernfalls auf den System-`PATH` zurück.

### 3. Anwendung starten & bauen

```bash
# Entwicklungsmodus (Vite + Tauri 2)
npx @tauri-apps/cli@2 dev

# Produktions-Build (erstellt Plattform-Installer)
npx @tauri-apps/cli@2 build
```

---

## DaVinci-Resolve-21-Workflow

### Variante A: Direkt über einen Medienordner

1. In **1. Projekt & Import** ein neues Projekt anlegen und einen oder mehrere Ordner rekursiv scannen.
2. In **2. Sichten** die 5 Hover-Thumbnails prüfen, die Bild- und Tonanalyse starten und Clips bei Bedarf manuell behalten oder aussortieren.
3. In **3. Schnittregeln** den Trimming-Modus (*Anfang & Ende säubern* oder *Bestes Fenster*), Längenbegrenzungen, Sprach-Vorlauf, End-Klick-Schutz sowie die O-Ton-Normalisierung festlegen und den Schnittplan berechnen.
4. In **4. Export** die Timeline als **FCPXML 1.9** speichern.
5. In **DaVinci Resolve 21 Free** über **File → Import → Timeline…** die erzeugte `.fcpxml`-Datei importieren.

### Variante B: Round-Trip mit einer Resolve-Timeline

1. Clips in DaVinci Resolve 21 Free grob vorsortieren und über **File → Export → Timeline…** als **FCPXML 1.9** exportieren.
2. Die `.fcpxml`-Datei in **1. Projekt & Import** einlesen — Clip-Reihenfolge, bestehende In-/Out-Grenzen sowie Timeline-FPS und -Auflösung bleiben erhalten.
3. Analyse, Trimming und O-Ton-Normalisierung durchführen, anschließend als neue `.fcpxml`-Datei exportieren und wieder in Resolve importieren.

### Hinweise zu 9:16-Clips & Lautheitsnormalisierung

- **9:16-Hochformat-Clips**: Das Tool schreibt bewusst keine erzwungenen `<adjust-transform>`-Skalierungen in die FCPXML-Datei. Stellen Sie das gewünschte Verhalten direkt in den DaVinci-Resolve-Projekteinstellungen unter **Image Scaling → Mismatched resolution files** ein (z. B. *Scale entire image to fit* oder *Scale full frame with crop*).
- **O-Ton-Normalisierung**: Die berechneten Pegelkorrekturen werden nicht-destruktiv über `<adjust-volume amount="…dB"/>` an Resolve übergeben und lassen sich dort im Inspector pro Clip jederzeit nachjustieren.

---

## Qualitätssicherung & CI/CD

### Lokale Prüfungen

Frontend-Checks:

```bash
npm run format:check
npm run lint
npm run typecheck
npm run build
```

Rust-Checks (Cargo-Workspace `cutcore` + `src-tauri`):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### GitHub Actions (`.github/workflows/ci.yml`)

Die CI-Pipeline führt bei jedem Push und Pull Request drei Stufen aus:

1. **`frontend-checks`** (`ubuntu-latest`, Node 22): `npm ci`, Format-Check, ESLint und Produktions-Build (`vue-tsc` + Vite).
2. **`rust-checks`** (`ubuntu-latest`, Rust stable): Erzeugt Placeholder-Sidecars für `tauri::generate_context!()` und prüft `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` sowie `cargo test --workspace`.
3. **`build-desktop`** (bei Push auf `master`/`main`, `v*`-Tags oder manuellem `workflow_dispatch`): Erstellt fertige Installationspakete inklusive strikt LGPL-lizenzierter FFmpeg/FFprobe-Sidecars für:
   - **Windows x64** (`x86_64-pc-windows-msvc`): MSI- & NSIS-Installer
   - **macOS Apple Silicon** (`aarch64-apple-darwin`): DMG-Image
   - **macOS Intel** (`x86_64-apple-darwin`): DMG-Image

---

## Lizenz & FFmpeg-LGPL-Hinweis

- Der eigene Anwendungscode von **Reise-Schnitt-Tool** steht unter der **MIT-Lizenz**.
- Diese Anwendung verwendet **FFmpeg** und **FFprobe** ([ffmpeg.org](https://ffmpeg.org)), lizenziert unter der **GNU Lesser General Public License (LGPL) Version 2.1 oder neuer** (strikt ohne `--enable-gpl` und ohne `--enable-nonfree`). FFmpeg und FFprobe werden als eigenständige externe Programme aufgerufen und nicht statisch mit der Anwendung verknüpft.

Vollständige Lizenzhinweise, Quellcode-Links, eine Anleitung zum Austausch der Sidecar-Binaries sowie die Auflistung aller verwendeten Open-Source-Bibliotheken finden Sie in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
