# tonearm

**[tonearm](https://github.com/YuriDrak/tonearm)** is a self-hosted music player for your own
library. One Rust core, three frontends: a Linux desktop app, an Android app, and a
headless hub that lets the devices control each other.

![CI](https://github.com/YuriDrak/tonearm/actions/workflows/ci.yml/badge.svg)
![License](https://img.shields.io/badge/license-MPL--2.0-blue)

It streams from **Navidrome / Subsonic / OpenSubsonic** and **Jellyfin**, or plays local
folders, and it does its own decoding, DSP and output: gapless playback, crossfades, a
graphic and parametric EQ, ReplayGain, dynamics, crossfeed, skip-silence, speed and pitch,
on a wait-free render thread.

> Status: the Linux desktop client is code-complete. The Android app is in progress —
> everything described below is implemented, a first build has run on a phone, and the
> remaining work is device verification.

## Screenshots

| Home | Library | Now Playing | Sound |
|---|---|---|---|
| ![Home](docs/screenshots/home-dark.png) | ![Library](docs/screenshots/library-albums-dark.png) | ![Now Playing](docs/screenshots/nowplaying-dark.png) | ![Sound](docs/screenshots/sound-hub-dark.png) |

| Search | Queue | Devices | Graphic EQ |
|---|---|---|---|
| ![Search](docs/screenshots/search-dark.png) | ![Queue](docs/screenshots/queue-dark.png) | ![Devices](docs/screenshots/devices-dark.png) | ![Graphic EQ](docs/screenshots/graphic-eq-dark.png) |

## Features

- **Sources** — Navidrome / Subsonic / OpenSubsonic and Jellyfin, plus local folders on
  disk and on the phone (`MediaStore`). Incremental, cancellable sync; credentials live in
  the platform secret store, never in the database.
- **Library** — albums, artists, tracks, genres, playlists and full-text search over a
  local SQLite library (FTS5), with M3U import/export.
- **Playback** — gapless, sample-exact splicing with crossfade, transport fades and
  resampling to the device rate. Decoding through symphonia; output through cpal
  (PipeWire/PulseAudio/ALSA on Linux, AAudio on Android). Server streams start playing
  while they download, seeks are instant, and slow links can stream as MP3 per server.
- **DSP** — ReplayGain, preamp, 5/10/15/31-band graphic EQ over a live curve, parametric EQ,
  AutoEQ profile import, dynamics, crossfeed, limiter, skip-silence, speed/pitch. Every
  stage is bypassable and the bypass path is bit-identical to the input.
- **Remote control** — pair two instances and control one from the other: queue, transport
  and now-playing stay in sync, and playback can be handed over to another device without
  losing position. Peer-to-peer over the LAN, with an optional hub.
- **Hub** — `tonearmd` is a small static daemon for an always-on board. It relays between
  devices that cannot reach each other directly. Audio never passes through it.
- **Desktop integration** — MPRIS over D-Bus: media keys, desktop widgets and player
  applets work out of the box.

## Platforms

| Platform | UI | Status |
|---|---|---|
| Linux desktop | [Slint](https://slint.dev) | Code-complete |
| Android | Jetpack Compose, Material 3, Media3 | In progress |
| Windows desktop | Slint | Planned |
| Android Auto | — | Planned |

## Building

The workspace is Rust 2024 edition (rustc 1.93+). Frontends talk to the core through
`tonearm-app`; nothing else knows about all the services.

### Linux desktop

```bash
sudo apt install libfontconfig-dev libxkbcommon-dev libasound2-dev \
                 libwayland-dev libx11-dev libdbus-1-dev
cargo run -p tonearm-desktop
```

The binary is called `tonearm`. The core reads audio through cpal, so PipeWire,
PulseAudio and ALSA all work; playback does not need a daemon.

### Android

Needs an Android SDK with NDK r30, `cargo-ndk`, the `aarch64-linux-android` and
`x86_64-linux-android` Rust targets, and JDK 17+.

The signed APK for the current version is attached to
[Releases](https://github.com/YuriDrak/tonearm/releases) — Android 8.0 or newer, no Play
Store, no Google services. To build it yourself:

```bash
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk --locked
scripts/build-android.sh debug
```

The script builds `tonearm-ffi` for each ABI, regenerates the Kotlin bindings with UniFFI
and assembles the APK under `android/app/build/outputs/apk/`. Open `android/` in Android
Studio for IDE builds.

### Hub

The optional home hub (`tonearmd`) runs on any Linux box (Raspberry Pi, NAS, VPS), with Docker
or as a static binary:

```bash
docker compose -f packaging/docker/compose.yaml up -d --build
docker compose -f packaging/docker/compose.yaml exec tonearmd /tonearmd pair
```

`tonearmd pair` prints a pairing code and the address to enter on your devices. Installation,
systemd, configuration and security are covered in **[docs/self-hosting.md](docs/self-hosting.md)**.

## Tests

```bash
cargo test --workspace                       # core, providers, playback, DSP, protocol
TONEARM_DBUS_TESTS=1 dbus-run-session -- \
  cargo test -p tonearm-linux                # MPRIS against a private session bus
cargo fmt --all --check
cargo clippy --workspace --all-targets
```

Providers are tested against in-process fake servers; audio fixtures are generated at test
time, so the repository contains no media files. CI runs fmt, clippy, the full test suite,
the Android cross-build and the ARM64 hub build.

## Repository layout

```text
crates/
  tonearm-core/      domain model, IDs, settings schema (no I/O)
  tonearm-library/   SQLite schema and migrations, repositories, scanner, search
  tonearm-sources/   provider modules (Subsonic, Jellyfin, local files)
  tonearm-playback/  decoder registry, render thread, gapless, crossfade, output
  tonearm-dsp/       real-time processors: EQ, ReplayGain, dynamics, crossfeed, …
  tonearm-remote/    remote-control protocol: discovery, pairing, sessions, handoff
  tonearm-app/       AppCore facade shared by every frontend
  tonearm-ffi/       UniFFI bindings for Android
  tonearm-linux/     MPRIS, Secret Service, XDG integration
  tonearm-desktop/   Slint desktop app (binary: tonearm)
  tonearmd/          headless hub / player daemon
  tonearm-testkit/   generated fixtures and fake servers
android/             Gradle project: Compose UI and the Media3 playback service
docs/                design records, hub guide, screenshots
packaging/           systemd unit and desktop entry
```

More detail: [ARCHITECTURE.md](ARCHITECTURE.md) (design, threading, crate choices),
[PROTOCOL.md](PROTOCOL.md) (the remote-control wire protocol), [PROGRESS.md](PROGRESS.md)
(milestone and feature status), and [docs/android-ui.md](docs/android-ui.md) (design
tokens and motion).

## Clean-room note

tonearm is an independent implementation. Its behaviour is driven by a written functional
specification and public API documentation; no code, assets, strings or database schema
from any other player is included or reused. The specification itself is maintained
privately and is not part of this repository.

## License

[Mozilla Public License 2.0](LICENSE). You can use, modify and redistribute tonearm,
including in a larger work; changes to MPL-covered files must stay under the MPL.

Third-party components keep their own licenses: Slint (royalty-free, attribution
required), symphonia (MPL-2.0), cpal, rusqlite (public domain SQLite), UniFFI (MPL-2.0),
Jetpack Compose and Media3 (Apache-2.0). FFmpeg, when enabled, is LGPL-2.1+ and
dynamically linked.
