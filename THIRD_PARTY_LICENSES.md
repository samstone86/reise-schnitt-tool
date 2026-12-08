# Third-Party Licenses & Notices

**Reise-Schnitt-Tool** is licensed under the MIT License. It bundles or depends on the third-party open-source software listed below.

---

## 1. FFmpeg & FFprobe (GNU LGPL v2.1 or later)

Reise-Schnitt-Tool uses **FFmpeg** and **FFprobe** (<https://ffmpeg.org>), licensed under the **GNU Lesser General Public License (LGPL) version 2.1 or later**.

### Key Compliance Facts

- **External process execution only:** `ffmpeg` and `ffprobe` are executed strictly as standalone external sidecar executables (or via the system `PATH`). They are **never** statically or dynamically linked into the Reise-Schnitt-Tool binary.
- **Strictly LGPL builds (no GPL / no nonfree):** All bundled binaries are built or sourced strictly **without** `--enable-gpl` and **without** `--enable-nonfree`. The project's sidecar scripts (`scripts/fetch-ffmpeg-sidecars.mjs` and `scripts/build-ffmpeg-lgpl-macos.sh`) automatically verify the `-version` output and fail if either flag is present.
- **Windows builds:** Downloaded from BtbN FFmpeg-Builds LGPL releases (`ffmpeg-master-latest-win64-lgpl.zip`, <https://github.com/BtbN/FFmpeg-Builds>).
- **macOS builds:** Compiled directly from official FFmpeg source tarballs (<https://ffmpeg.org/releases/>) using `scripts/build-ffmpeg-lgpl-macos.sh` with `--disable-gpl --disable-nonfree`.

### Source Code & License Text

- **FFmpeg Official Source Code & Releases:** <https://ffmpeg.org/download.html>
- **GNU LGPL v2.1 Full License Text:** <https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html>

### In-App Notice (German)

> Reise-Schnitt-Tool verwendet FFmpeg und FFprobe (https://ffmpeg.org), lizenziert unter der GNU Lesser General Public License (LGPL) Version 2.1 oder neuer (ohne GPL-Komponenten). FFmpeg und FFprobe werden als eigenständige externe Programme aufgerufen und nicht statisch mit der Anwendung verknüpft. Der zugehörige FFmpeg-Quellcode sowie Lizenzinformationen sind unter https://ffmpeg.org/download.html verfügbar.

### Replacing FFmpeg / FFprobe Binaries

In accordance with the GNU LGPL, users may replace the `ffmpeg` and `ffprobe` binaries used by Reise-Schnitt-Tool with their own compatible builds:

1. **Before building from source (`src-tauri/binaries/`):**
   Replace the target-triple-suffixed executables inside `src-tauri/binaries/`:
   - Windows (x64): `ffmpeg-x86_64-pc-windows-msvc.exe` and `ffprobe-x86_64-pc-windows-msvc.exe`
   - macOS (Apple Silicon): `ffmpeg-aarch64-apple-darwin` and `ffprobe-aarch64-apple-darwin`
   - macOS (Intel): `ffmpeg-x86_64-apple-darwin` and `ffprobe-x86_64-apple-darwin`
   - Linux (x64): `ffmpeg-x86_64-unknown-linux-gnu` and `ffprobe-x86_64-unknown-linux-gnu`
2. **In an installed desktop bundle:**
   Replace the bundled `ffmpeg` / `ffprobe` executables located next to the main application executable or inside the application's `binaries/` resource directory.
3. **Using system `PATH`:**
   Remove the bundled `ffmpeg` and `ffprobe` sidecar executables from the application directory. Reise-Schnitt-Tool checks bundled sidecars first and automatically falls back to `ffmpeg` and `ffprobe` found on the system `PATH` (see `src-tauri/src/sidecar.rs`).

---

## 2. Core Rust Dependencies

| Crate | Version | License | Project / Source |
| --- | --- | --- | --- |
| `tauri` | 2.x | Apache-2.0 OR MIT | <https://github.com/tauri-apps/tauri> |
| `tauri-build` | 2.x | Apache-2.0 OR MIT | <https://github.com/tauri-apps/tauri> |
| `tauri-plugin-dialog` | 2.x | Apache-2.0 OR MIT | <https://github.com/tauri-apps/plugins-workspace> |
| `tauri-plugin-shell` | 2.x | Apache-2.0 OR MIT | <https://github.com/tauri-apps/plugins-workspace> |
| `tauri-plugin-opener` | 2.x | Apache-2.0 OR MIT | <https://github.com/tauri-apps/plugins-workspace> |
| `serde` | 1.x | MIT OR Apache-2.0 | <https://github.com/serde-rs/serde> |
| `serde_json` | 1.x | MIT OR Apache-2.0 | <https://github.com/serde-rs/json> |
| `rayon` | 1.10 | MIT OR Apache-2.0 | <https://github.com/rayon-rs/rayon> |
| `quick-xml` | 0.37 | MIT | <https://github.com/tafia/quick-xml> |
| `chrono` | 0.4 | MIT OR Apache-2.0 | <https://github.com/chronotope/chrono> |
| `thiserror` | 2.x | MIT OR Apache-2.0 | <https://github.com/dtolnay/thiserror> |
| `anyhow` | 1.x | MIT OR Apache-2.0 | <https://github.com/dtolnay/anyhow> |
| `tracing` | 0.1 | MIT | <https://github.com/tokio-rs/tracing> |
| `tracing-subscriber` | 0.3 | MIT | <https://github.com/tokio-rs/tracing> |
| `tracing-appender` | 0.2 | MIT | <https://github.com/tokio-rs/tracing> |
| `tokio` | 1.x | MIT | <https://github.com/tokio-rs/tokio> |

Transitive Rust dependencies and exact locked versions are recorded in `Cargo.lock`.

---

## 3. Core Frontend & Tooling Dependencies

| Package | Version | License | Project / Source |
| --- | --- | --- | --- |
| `vue` | ^3.5.13 | MIT | <https://github.com/vuejs/core> |
| `pinia` | ^3.0.1 | MIT | <https://github.com/vuejs/pinia> |
| `@tauri-apps/api` | ^2.5.0 | Apache-2.0 OR MIT | <https://github.com/tauri-apps/tauri> |
| `@tauri-apps/plugin-dialog` | ^2.2.0 | Apache-2.0 OR MIT | <https://github.com/tauri-apps/plugins-workspace> |
| `@tauri-apps/plugin-opener` | ^2.2.0 | Apache-2.0 OR MIT | <https://github.com/tauri-apps/plugins-workspace> |
| `tailwindcss` / `@tailwindcss/vite` | ^4.1.4 | MIT | <https://github.com/tailwindlabs/tailwindcss> |
| `daisyui` | ^5.0.28 | MIT | <https://github.com/saadeghi/daisyui> |
| `vite` | ^6.2.6 | MIT | <https://github.com/vitejs/vite> |
| `@vitejs/plugin-vue` | ^5.2.3 | MIT | <https://github.com/vitejs/vite-plugin-vue> |
| `typescript` | ^5.8.3 | Apache-2.0 | <https://github.com/microsoft/TypeScript> |
| `vue-tsc` | ^2.2.8 | MIT | <https://github.com/vuejs/language-tools> |
| `eslint` / `@eslint/js` | ^9.24.0 | MIT | <https://github.com/eslint/eslint> |
| `eslint-plugin-vue` | ^10.0.0 | MIT | <https://github.com/vuejs/eslint-plugin-vue> |
| `typescript-eslint` | ^8.30.1 | MIT | <https://github.com/typescript-eslint/typescript-eslint> |
| `eslint-config-prettier` | ^10.1.2 | MIT | <https://github.com/prettier/eslint-config-prettier> |
| `globals` | ^16.0.0 | MIT | <https://github.com/sindresorhus/globals> |
| `prettier` | ^3.5.3 | MIT | <https://github.com/prettier/prettier> |

Transitive npm dependencies and exact locked versions are recorded in `package-lock.json`.
