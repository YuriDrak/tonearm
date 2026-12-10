# CLAUDE.md

Guidance for Claude working on this repository (codename `tonearm`).

## Scope decisions (owner)

- **Media sources: only Navidrome (Subsonic/OpenSubsonic) and Jellyfin.** (2026-12-10)
  Do not work on any other media source — no Emby, Plex, Kodi, Audiobookshelf,
  WebDAV, SMB, or cloud drives (Google Drive, OneDrive, Dropbox, Box, pCloud) —
  until the owner says otherwise. The desktop add-source menu offers only these
  two. Providers already written (`tonearm-sources`: `jellyfin` also covers
  Emby, `plex`, `audiobookshelf`, `kodi`, `webdav`, `smb`) are **parked**:
  keep them compiling and their tests passing, but do not extend them or
  expose them in the UI.
- **Phases:** phase 1 = Linux desktop client (code-complete). **Phase 2
  (Android) started 2026-12-10 at the owner's request**: Kotlin + Jetpack
  Compose UI, Media3 playback service, UniFFI bindings (`tonearm-ffi`) to the
  Rust core; the owner chose this over packaging the Slint UI. Android Auto
  (phase 3) and Windows (phase 4) are not started until the owner says so.
- **Remote control:** peer-to-peer PROTOCOL.md v1 plus a hub role
  (PROTOCOL.md §16) served by `tonearmd` on the owner's Orange Pi.
- **Desktop UI:** Slint (Linux and Windows); Android will use Jetpack Compose.

## Working rules

- Work autonomously; ask only for hard-to-reverse decisions (framework changes,
  protocol redesign, scope).
- Commit small and often with clear messages; do not push unless asked.
- Keep `PROGRESS.md` updated after every milestone (done / in progress / blocked).
- Write tests for the core and the remote protocol. Providers are tested
  against in-process fake servers (`tonearm-testkit::servers`).
- Clean room: implement from the spec in `docs/symfonium-spec/`, never from the
  reverse-engineering evidence in `../synfocomp-evidence` (STATE.md §6).
- Never handle passwords for real accounts: the owner enters them in the app;
  diagnostics (`cargo run -p tonearm-app --example source-check`) use the app's
  stored credentials and never print them.

## Building

- This machine lacks `libfontconfig-dev`. Until it is installed, build the
  desktop crate with
  `PKG_CONFIG_PATH=$HOME/.local/share/tonearm-devshim/pkgconfig`.
- MPRIS tests: `TONEARM_DBUS_TESTS=1 dbus-run-session -- cargo test -p tonearm-linux`.
- Hub for the Pi (static ARM64): `cargo build --release -p tonearmd
  --no-default-features --target aarch64-unknown-linux-musl` (docs/pi-hub.md).
- CI (`.github/workflows/ci.yml`) runs fmt, clippy with `-D warnings`, tests,
  the Android cross-build and the Pi build.
