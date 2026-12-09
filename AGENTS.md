# AGENTS.md — Leonardo PreCut

Project-specific rules for all agents and swarm workers in this repository.

## Strictly Forbidden
- **NEVER** inspect, read, list, or reference `cold_place_resolve_15s/`.
- **NEVER** use GPL/nonfree FFmpeg encoders (`libx264`, `libx265`, etc.) — strictly LGPL only (`h264_mf`, `h264_videotoolbox`, `libopenh264`, `mpeg4`).
- **NEVER** use `unwrap()` or `expect()` in Rust production code (only allowed inside `#[cfg(test)]`).

## Rust Formatting Rules (`cargo fmt --all -- --check`)
`cargo` / `rustfmt` is **not** installed locally on this Windows host; GitHub Actions runs `cargo fmt --all -- --check` with default `rustfmt` settings. Follow these exact `rustfmt` width heuristics whenever writing or editing Rust:

1. **Line max width (`max_width = 100`):** No line over 100 columns.
2. **Function & macro calls (`fn_call_width = 60`):** Any call whose arguments + parentheses (e.g. `assert_eq!(a, b)`, `foo(x, y, z)`) exceed **60 characters** MUST be wrapped with one argument per line and a trailing comma (except `assert_eq!`/`assert!` macros, which have NO trailing comma after the last argument!).
   - Keep `let actual = ...;` in a local variable before `assert_eq!(actual, expected);` to avoid guessing `fn_call_width` wrapping!
3. **Method chains (`chain_width = 60`):** Any method chain (e.g. `a.b().c().d()`) whose total width exceeds **60 characters** MUST be wrapped with one `.method()` per line.
4. **Array literals (`array_width = 60`):** Short array literals exceeding **60 characters** wrap across multiple lines; keep test array literals `<= 60` characters.
5. **Single-expression `match` arms:** Do NOT wrap a single expression in `{ ... }` braces — write `Pat => expr,` directly.
6. **Avoid `clippy::useless_vec`:** In tests, pass array literals `[...]` instead of `vec![...]` whenever only a slice `&[T]` or `IntoIterator` is needed.

## Release & Version Bumping
- Before **every** commit/push to GitHub, run `npm run version:bump` (updates `package.json`, `Cargo.toml`, and `src-tauri/tauri.conf.json`) and add an entry to `CHANGELOG.md`.
