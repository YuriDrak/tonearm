# CLAUDE.md

Notes for AI assistants and contributors working in this repository.

`tonearm` is a self-hosted music player: one Rust core (`tonearm-app` and its crates) with
a Slint desktop frontend, a Jetpack Compose Android frontend, and a headless hub daemon.
Read `README.md`, `ARCHITECTURE.md` and `PROTOCOL.md` before changing anything structural.

## Scope

- **Media sources are Navidrome (Subsonic/OpenSubsonic) and Jellyfin**, plus local files.
  Do not add other sources until the maintainer asks.
- **Platforms:** Linux desktop is done. Android is in progress. Windows and Android Auto
  are planned but not started.
- Keep `PROGRESS.md` updated when a milestone or feature status changes.

## Working rules

- Keep changes consistent with the structure, naming and style of the surrounding code.
- New behaviour in the core, the playback engine, the DSP chain and the remote protocol
  needs tests. Providers are tested against in-process fake servers
  (`tonearm-testkit::servers`); audio fixtures are generated at test time, so never commit
  media files.
- Never commit credentials, tokens, keystores or anything from a real account. The app
  stores secrets in the platform secret store; diagnostics use the app's stored
  credentials and never print them.
- Real-time safety is a hard rule in `tonearm-dsp` and the playback render thread: no
  allocation, locking, I/O or logging in the processing path.
- `tonearm-core` and `tonearm-dsp` do no I/O. Only `tonearm-app` knows about all services.
- Run `cargo fmt --all` and `cargo clippy --workspace --all-targets` before committing.
  CI treats warnings as errors.

## Building

```bash
# Linux desktop (needs the X11/Wayland, fontconfig, ALSA and D-Bus dev packages)
cargo run -p tonearm-desktop

# Tests, including MPRIS against a private session bus
cargo test --workspace
TONEARM_DBUS_TESTS=1 dbus-run-session -- cargo test -p tonearm-linux

# Android APK (NDK r30, cargo-ndk, JDK 17+)
scripts/build-android.sh debug

# Static hub for ARM64 boards
cargo build --release -p tonearmd --no-default-features \
  --target aarch64-unknown-linux-musl
```

Package layout, the dependency graph and the reason for each crate choice are in
`ARCHITECTURE.md` §4. Hub deployment is in `docs/self-hosting.md`.
