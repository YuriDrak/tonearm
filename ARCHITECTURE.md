# ARCHITECTURE

Revision 2, 2026-12-10. Revision 1 (2026-12-09) replaced the earlier Linux-only design (superseded).

**Changes in revision 2** (owner's brief, 2026-12-10): phases re-ordered (§16: Linux desktop first, then Android, Android Auto, Windows); desktop UI is **Slint** instead of GTK4 (§4.3); remote control gains a **hub** role served by an always-on daemon on an Orange Pi 4A (§12, PROTOCOL.md §16).

Inputs:

- the functional specification (Areas 01–16) and its list of unknowns, both maintained
  outside this repository;
- decisions taken in Phase 0/1: clean-room boundary, **our own schema**, native UI per
  platform.

Working codename: **`tonearm`** (crate prefix `tonearm-`). It is a placeholder until the product name is chosen; renaming is a mechanical find-and-replace before the first release.

Every decision below is a **design decision** for our application. Statements about the original app are cited as spec Areas (e.g. "A03 §4"), never as code.

---

## 1. Goals and non-goals

**Goals (v1)**

1. A shared Rust core that owns library, providers, sync, playback, DSP, cache, casting and remote control.
2. First-class frontends: **Linux desktop** (Slint, phase 1), **Android** (Jetpack Compose + Media3 shell, phase 2), **Android Auto** (phase 3) and **Windows desktop** (the same Slint app, phase 4). Plus a **headless daemon** for an Orange Pi 4A / Raspberry Pi class board that acts as remote-control hub and optionally as a player.
3. Feature parity with the spec, delivered in the vertical slices listed in §16.
4. Original remote-control protocol between instances (PROTOCOL.md, Phase 3).

**Non-goals (v1)**

- USB-exclusive / libusb DAC driver, native DSD output, vendor DAC paths (A03 §4). PCM output only; DSD is decoded to PCM. Revisit after v1.
- Reading the original app's backups or database.
- Wear OS standalone app (v1 relies on Media3's session, which Wear shows automatically). Standalone watch app after v1.
- macOS. Nothing should preclude it, but it is not built or tested. (Windows is phase 4: platform code stays behind traits so it can be added without touching the core.)

---

## 2. System context

```mermaid
flowchart LR
  user([User])
  subgraph devices[Our app instances]
    android[Android app<br/>phone / tablet / TV / car]
    desktop[Linux desktop app]
    headless[Headless player<br/>Raspberry Pi]
  end
  user --> android
  user --> desktop
  android <-->|remote protocol<br/>mDNS + WSS| desktop
  android <-->|remote protocol| headless
  desktop <-->|remote protocol| headless

  servers[(Music servers<br/>Subsonic, Jellyfin, Emby,<br/>Plex, Kodi, Audiobookshelf)]
  files[(File sources<br/>local, SMB, WebDAV)]
  clouds[(Cloud drives<br/>GDrive, OneDrive, Dropbox,<br/>Box, pCloud)]
  renderers[[Renderers<br/>Chromecast, UPnP/DLNA, Sonos, Kodi]]
  meta[(Public metadata APIs<br/>MusicBrainz, lyrics, AutoEQ db)]

  android --> servers & files & clouds & meta
  desktop --> servers & files & clouds & meta
  headless --> servers & files
  android --> renderers
  desktop --> renderers

  car[Android Auto / AAOS] -->|MediaLibraryService| android
  wear[Wear OS] -->|Media3 session| android
  desk[Desktop shell<br/>MPRIS, media keys] -->|D-Bus| desktop
  desk -->|D-Bus| headless
```

---

## 3. Platform split and the shared core

```mermaid
flowchart TB
  subgraph rust[Shared Rust core - identical on all platforms]
    facade[tonearm-app<br/>AppCore facade: commands, queries, events]
    domain[core · library · sources · playback · dsp · cache · cast · remote]
    facade --> domain
  end

  subgraph androidside[Android]
    ffi[UniFFI Kotlin bindings<br/>libtonearm_ffi.so]
    shim[Kotlin platform shim<br/>MediaLibraryService, notification,<br/>audio focus, permissions, Keystore,<br/>device callbacks, widgets]
    compose[Jetpack Compose UI]
    compose --> ffi
    shim --> ffi
  end

  subgraph linuxside[Linux]
    gtk[Slint desktop UI<br/>tonearm-desktop]
    hl[Headless daemon<br/>tonearmd]
    lshim[Linux shim: MPRIS, Secret Service,<br/>inhibit, XDG paths, PipeWire]
    gtk --> lshim
    hl --> lshim
  end

  ffi --> facade
  gtk --> facade
  hl --> facade
```

### 3.1 What lives where

| Concern | Rust core | Android Kotlin shim | Linux shim |
|---|---|---|---|
| Library, search, smart filters, playlists, mixes | ✔ | — | — |
| Providers, sync, credentials logic | ✔ | Keystore-backed secret store | Secret Service store |
| Queue, playback engine, decode, DSP, crossfade, ReplayGain | ✔ | — | — |
| Audio output stream | ✔ (cpal: AAudio / PipeWire / ALSA) | output-device change events | — |
| Media session, notification, Android Auto browse tree | data from core | ✔ Media3 | MPRIS |
| Audio focus, becoming-noisy, headset/BT rules | policy in core | ✔ platform events | — (PipeWire handles) |
| Foreground service, wake/Wi-Fi locks | — | ✔ | systemd-inhibit / logind |
| Permissions, SAF folder grants | — | ✔ | portals (Flatpak) |
| Widgets, shortcuts, TV layout | — | ✔ | — |
| Casting (Chromecast, UPnP, Sonos, Kodi) | ✔ | Wi-Fi multicast lock | — |
| Remote protocol (server + client) | ✔ | FGS while serving | — |
| Offline cache and downloads | ✔ | FGS / WorkManager trigger | — |

### 3.2 Why the Android pieces must be Kotlin

These are Android framework contracts. They need Java classes that the system instantiates, binds or calls back on the main thread:

| Piece | Why it cannot be Rust-only |
|---|---|
| `MediaLibraryService` + `MediaSession` (Media3) | The system, Android Auto, Wear, Bluetooth AVRCP and lock screen bind to a `Service` declared in the manifest and talk to it over Binder. Media3 is a Java/Kotlin library. |
| Media notification | Built by `MediaNotification.Provider`; must be posted from the service. |
| Foreground service lifecycle | `startForeground` with a typed FGS (`mediaPlayback`, `dataSync`) must be called from the service within the platform deadline. |
| Audio focus, `ACTION_AUDIO_BECOMING_NOISY`, `AudioDeviceCallback` | Java APIs and broadcast receivers. |
| Runtime permissions, SAF (`ACTION_OPEN_DOCUMENT_TREE`), persisted URI grants | Activity-result APIs. |
| Android Keystore | Java-only API for hardware-backed keys. |
| App widgets (Glance), shortcuts, TV leanback launcher | Manifest components and RemoteViews. |
| Content URIs (`content://`) for local files | `ContentResolver`. The shim exposes a read callback (open, read, seek) to the core. |

The shim stays **thin**: it translates platform events into core commands and renders core state. No business rules live in Kotlin.

---

## 4. Cargo workspace

```text
tonearm/
├─ Cargo.toml                 (workspace, shared lints, versions)
├─ crates/
│  ├─ tonearm-core/           domain model, IDs, errors, settings schema, time, events (no I/O)
│  ├─ tonearm-library/        SQLite schema + migrations, repositories, scanner pipeline, tags, search (FTS5), smart filters
│  ├─ tonearm-sources/        Source trait + one module per provider (feature-gated)
│  ├─ tonearm-playback/       queue, decoder registry, render graph, crossfade, gapless, output (cpal), history
│  ├─ tonearm-dsp/            RT-safe processors: RG, preamp, EQ (graphic/parametric/AutoEQ), dynamics, crossfeed, …
│  ├─ tonearm-cache/          offline files, downloads, rolling cache, image cache, transcode jobs
│  ├─ tonearm-cast/           renderer abstraction, Chromecast (Cast v2), UPnP AV, Sonos, Kodi, LAN media proxy
│  ├─ tonearm-remote/         remote-control protocol (PROTOCOL.md): discovery, pairing, session, state sync
│  ├─ tonearm-app/            AppCore facade: owns runtime + services, command/query/event API
│  ├─ tonearm-ffi/            UniFFI exports of tonearm-app (cdylib for Android)
│  ├─ tonearm-linux/          Linux shims: MPRIS, Secret Service, inhibit, XDG paths
│  ├─ tonearm-desktop/        Slint desktop app for Linux and Windows (bin)
│  ├─ tonearmd/               headless player daemon (bin)
│  └─ tonearm-testkit/        fixtures: generated audio, fake providers (wiremock), temp libraries
├─ android/                   Gradle project: :app (Compose UI), :shim (service, session), :bindings (generated)
├─ docs/                      spec, ADRs
└─ tools/                     evidence scripts, test-server docker-compose
```

### 4.1 Dependency graph

```mermaid
flowchart BT
  core[tonearm-core]
  library[tonearm-library] --> core
  dsp[tonearm-dsp] --> core
  sources[tonearm-sources] --> core
  sources --> library
  playback[tonearm-playback] --> core
  playback --> dsp
  playback --> library
  cache[tonearm-cache] --> core
  cache --> sources
  cache --> library
  cast[tonearm-cast] --> core
  cast --> sources
  remote[tonearm-remote] --> core
  app[tonearm-app] --> library & sources & playback & cache & cast & remote
  ffi[tonearm-ffi] --> app
  linux[tonearm-linux] --> app
  gtk[tonearm-desktop] --> app
  gtk --> linux
  d[tonearmd] --> app
  d --> linux
  testkit[tonearm-testkit] -.dev-dep.-> library & sources & playback
```

Rules:

- `tonearm-core` and `tonearm-dsp` do **no I/O** and do not depend on tokio. `dsp` has no dependencies outside `core` and `std`.
- Only `tonearm-app` knows about all services. Frontends talk only to `tonearm-app`.
- `playback` does not depend on `sources`. It receives an `Arc<dyn MediaOpener>` (a byte-stream factory) from `app`. So the audio engine can be tested with local fixtures only.
- Provider modules are cargo features (`src-subsonic`, `src-jellyfin`, …), so the Pi build can drop clouds.

### 4.2 Crate choices

| Need | Choice | Why | Rejected |
|---|---|---|---|
| Async runtime | **tokio** 1.x (multi-thread, small worker count) | De-facto standard; reqwest, tungstenite and mdns integrate | async-std (stagnant), smol (smaller ecosystem) |
| HTTP | **reqwest** 0.13 + **rustls** (platform verifier) | Range requests, streaming bodies, proxies, custom headers. rustls avoids OpenSSL on Android. | hyper directly (more code), OpenSSL (Android packaging pain) |
| Database | **rusqlite** 0.43 (`bundled`, FTS5) + **rusqlite_migration** | Synchronous and predictable; bundled SQLite gives the same version and FTS5 everywhere; migrations keyed on `user_version` | sqlx (async adds nothing for an embedded DB, compile-time checks need a DB), diesel (heavy) |
| Tags | **lofty** 0.26 | Pure Rust; ID3v2/v1, Vorbis comments, APE, MP4 atoms, RIFF INFO; covers FLAC, MP3, Opus, Ogg, M4A, APE, WavPack, MPC, AIFF, WAV | TagLib FFI (C++ toolchain on Android) |
| Decoding | **symphonia** 0.6 (default) + **libopus** (via `opus` crate) + **FFmpeg** (`ffmpeg-next`, feature `ffmpeg`) for APE, MPC, WMA, TTA, WavPack, DSD→PCM | symphonia is pure Rust and cross-compiles trivially, covering MP3/AAC/ALAC/FLAC/Vorbis/PCM in MP4/MKV/Ogg/WAV/AIFF/CAF. It lacks Opus and the exotic formats the spec requires (A03 §2, transcoding-engine doc) | FFmpeg-only (large and LGPL linking obligations everywhere), GStreamer (heavy on Android) |
| Audio output | **cpal** 0.18 (`pipewire` feature on Linux; AAudio on Android) | One API for both targets. AAudio on Android gives low-latency/power-saving modes. The PipeWire backend gives per-app volume and device routing on Linux. | oboe crate (stale, C++ build), raw AAudio (no Linux reuse) |
| Resampling | **rubato** 5 | High-quality sinc + FFT resamplers, RT-safe after setup | libsamplerate FFI |
| Time-stretch / pitch | Our own WSOLA in `tonearm-dsp` (was: signalsmith-stretch) | No dependency, real-time safe, good for speech and music at 0.5–3× | signalsmith-stretch (MIT), Rubber Band (GPL/commercial) |
| RT ring buffers | **rtrb** | Wait-free SPSC, designed for audio | crossbeam channels (allocate) |
| FFT (waveform, smart fades, AutoEQ preview) | **realfft** | Fast, pure Rust | — |
| mDNS | **mdns-sd** 0.22 | No runtime dependency; works on Android with the multicast lock | libmdns, avahi FFI (Linux only) |
| SSDP/UPnP | Own small module on tokio UDP + `quick-xml` | UPnP AV subset is small; existing crates are thin or unmaintained | rupnp (limited control-point features) |
| Chromecast | **rust_cast** 0.21 (Cast v2 over TLS/protobuf) against the Default Media Receiver | Works on Linux and on Android builds without Google Play services; one implementation for both | Google Cast SDK (Android-only, needs GMS) |
| SMB | **smb** (pure Rust, MIT) | No libsmbclient (GPLv3, C toolchain) | pavao (libsmbclient) |
| WebDAV | reqwest + own PROPFIND (quick-xml) | Tiny surface | reqwest_dav (extra deps, little gain) |
| Remote transport | **tokio-tungstenite** + rustls; pairing crypto in PROTOCOL.md (Noise via **snow** or SPAKE2) | Decided in Phase 3 | — |
| Secrets (Linux) | **oo7** (Secret Service + file backend fallback) | Pure Rust, works headless with its file backend | keyring (fine too; oo7 has a better headless story) |
| MPRIS | **mpris-server** (zbus) | Maintained, async | hand-written zbus |
| FFI | **UniFFI** 0.33 | Generates Kotlin with async functions and callback interfaces; Mozilla-maintained | hand-written JNI (error-prone), flapigen |
| Desktop UI (Linux, Windows) | **Slint** 1.19 | One pure-Rust UI for both desktop platforms, few system dependencies, virtualised `ListView` for 100k rows, light enough for the Pi | GTK4 (second-class on Windows), Tauri (JS layer, WebKitGTK), Qt (C++ bridge) |
| Errors / logging | **thiserror**, **tracing** (+ `tracing-android` on Android) | Standard; structured, redactable | — |
| Serialisation | **serde** + serde_json | Settings blobs, profiles, protocol | — |

Licences: all choices above are MIT/Apache/MPL-2.0/BSD, except FFmpeg (LGPL-2.1+ when built without GPL components). FFmpeg is **feature-gated and dynamically linked**. The application licence is still an open decision (§18).

### 4.3 UI toolkit trade-off (decision record)

Options considered: (a) native per platform: Compose + GTK4; (b) Slint on the desktop, Compose on Android; (c) Flutter or Tauri with a Rust core.

**Revision 1** chose (a). **Revision 2 (2026-12-10, owner's decision): (b)**, because Windows became a target (phase 4).

- **Desktop (Linux + Windows): Slint.** One UI code base in Rust for both desktop platforms; no GTK runtime to ship on Windows. Accessibility goes through AccessKit (AT-SPI on Linux, UIA on Windows); it is less mature than GTK's, so it is tested explicitly with Orca. Used under Slint's royalty-free licence, which requires an attribution (an "About" entry).
- **Android: Jetpack Compose**, unchanged: Material 3, TalkBack, Media3, Glance widgets, Android Auto.
- **Cost:** two UI code bases (Slint, Compose). **Mitigation:** UIs are thin views over `tonearm-app`, which exposes ready-to-render *view state* (sorted, filtered, paged lists; formatted strings come from templates in the core). Most behaviour is therefore written once.
- (c) adds a third runtime and a JS/Dart layer for no gain in the core.

---

## 5. The AppCore facade (`tonearm-app`)

One object per process, created by the frontend with a platform bundle:

```text
AppCore::start(PlatformConfig {
    data_dir, cache_dir,
    secret_store: Box<dyn SecretStore>,          // Keystore (Android) / oo7 (Linux)
    content_resolver: Option<Box<dyn ContentIo>>,// Android content:// access
    platform_events: Box<dyn PlatformSink>,      // core → platform (show notification state, request FGS, …)
    device_info, locale, …
})
```

API shape, which is the same for UniFFI and native Rust callers:

- **Commands** (async, fire-and-forget or with a result): `play(items, start_index, origin)`, `enqueue_next`, `seek`, `set_volume`, `add_provider`, `sync(provider, full)`, `select_renderer`, `pair_remote`, …
- **Queries** (async, paged): `library.albums(filter, sort, page)`, `search(q)`, `queue.snapshot()`, `settings.get(key)`.
- **Events** (one subscription stream): `PlayerState`, `QueueChanged{version}`, `LibraryChanged{tables}`, `SyncProgress`, `DownloadProgress`, `RendererList`, `RemoteSession…`, `Error{code, context}`.

Large lists are never pushed as events. The UI receives a change notice with a version number and re-queries the visible page.

UniFFI specifics: the API surface lives in `tonearm-ffi` as `#[uniffi::export]` wrappers around `tonearm-app`. Async functions map to Kotlin `suspend` functions. The event stream maps to a callback interface implemented in Kotlin that forwards into a `SharedFlow`.

---

## 6. Data architecture (our own schema)

The schema is designed from the functional requirements (spec Areas 01–10), not copied. All timestamps are epoch milliseconds (UTC). Text uses NFC. Every table is `STRICT`.

```mermaid
erDiagram
  provider ||--o{ source_library : has
  provider ||--o{ track : supplies
  source_library ||--o{ track : contains
  album ||--o{ track : groups
  track }o--o{ artist : "track_artist (role)"
  album }o--o{ artist : album_artist
  track }o--o{ genre : track_genre
  track ||--|| track_user : "user state"
  track ||--o{ play_event : history
  track ||--o{ chapter : has
  playlist ||--o{ playlist_item : contains
  playlist_item }o--|| track : refers
  queue ||--o{ queue_item : contains
  queue_item }o--|| track : refers
  track ||--o| offline_file : cached
  download_job }o--|| track : fetches
  offline_rule ||--o{ download_job : spawns
  output_profile }o--o| eq_profile : uses
  provider ||--o{ user_sync_outbox : pending
  remote_peer ||--o{ remote_grant : allows
```

| Table | Purpose (spec ref) |
|---|---|
| `provider` | Kind, name, order, connection JSON (non-secret), `secret_ref`s, flags (Wi-Fi only, auto caches…) (A01 §2, §6) |
| `source_library` | Server library or chosen folder; media kind (music/audiobook); excluded/auto-cache flags |
| `track`, `album`, `artist`, `genre` (+ link tables with role) | Canonical metadata. Identity = `UNIQUE(provider_id, remote_id)`, surrogate `INTEGER` keys (A02) |
| `artwork` | Content-addressed image references (hash → cache path) |
| `track_user` | Rating, favourite, play/skip counts, last played/skipped, resume point (A09) |
| `play_event` | Append-only history (A09 §F9.1) |
| `user_sync_outbox` | Pending write-backs to providers (ratings, scrobbles), with retry state (A09 §F9.3–4) |
| `playlist`, `playlist_item` | Local, imported (sync mode: offline-first / online-first / read-only), smart (filter JSON) (A04, A01 §5.3) |
| `queue`, `queue_item` | Multiple persisted queues (retain N), position, shuffle order, repeat, speed/pitch, origin (A03 §3) |
| `chapter`, `lyrics`, `waveform` | Derived/cached per track (A06, A16 §5) |
| `offline_file`, `download_job`, `offline_rule` | Offline cache and download state machine (A05) |
| `eq_profile`, `output_profile` | Named DSP profiles; per-output settings keyed by stable output ID (A16 §2) |
| `setting` | Typed key/value (key, JSON value, scope: device or synced); schema and defaults in `tonearm-core` |
| `sync_state` | Per provider: last full/differential sync, cursor, result (A01 §5.2) |
| `remote_peer`, `remote_grant` | Paired devices, public keys, permissions (PROTOCOL.md) |
| `fts_track`, `fts_album`, `fts_artist` | FTS5 external-content indexes with `unicode61 remove_diacritics 2` |

Connections: SQLite in **WAL** mode. **One writer** (a dedicated thread owning a connection, fed by a channel of write jobs, which batches into transactions) plus a small **pool of read-only connections**. This removes `SQLITE_BUSY` handling from the code, and long syncs never block UI reads.

Secrets: never in SQLite. `provider.secret_ref` points into the platform `SecretStore`. Backups export secrets only if the user opts in, inside the encrypted archive.

Backup format (original): a ZIP containing `manifest.json` (version, content flags) plus JSON/SQLite exports, wrapped in age-style authenticated encryption (XChaCha20-Poly1305, Argon2id KDF, min 8-char passphrase). Specified in a later ADR.

---

## 7. Playback engine

### 7.1 Pipeline and threads

```mermaid
flowchart LR
  subgraph net[tokio workers]
    open[MediaOpener<br/>file / HTTP range / SMB / cache]
  end
  subgraph dec[Decoder thread x2<br/>normal priority]
    d1[Demux + decode<br/>symphonia / opus / ffmpeg]
    rs[Resample to engine rate<br/>rubato]
  end
  subgraph rnd[Render thread<br/>elevated priority, no alloc]
    mix[Transition mixer<br/>gapless splice / crossfade]
    ts[Skip silence, then<br/>speed / pitch (WSOLA)]
    chain[DSP chain<br/>preamp, EQ, dynamics,<br/>spatial, boost, limiter]
  end
  subgraph cb[Device callback<br/>RT thread owned by cpal]
    out[Copy + volume ramp<br/>+ underrun fill]
  end
  open -->|bytes| d1 --> rs -->|PCM f32<br/>rtrb ~5 s| mix --> ts --> chain -->|rtrb 100-250 ms| out
  ctrl[Engine controller<br/>tokio task] -.commands via rtrb.-> mix
  ctrl -.compiled plans<br/>bounded channel.-> chain
  out -.position / underruns<br/>atomics.-> ctrl
```

- **Two decoder slots** (current and next) are always available. Gapless is a sample-accurate splice of slot A's tail and slot B's head (encoder delay and padding from LAME/iTunSMPB/Opus pre-skip). Crossfade mixes both slots with the curve functions from A16 §5.
- **Large pre-DSP buffer** (≈5 s of decoded PCM) absorbs network and decode jitter. **Small post-DSP buffer** (100–250 ms) means EQ and volume changes are audible quickly.
- **Engine sample rate** = the device's native rate (queried from cpal). A "fixed output format" or "max sample rate" setting overrides it (A16 §6). Resampling happens once, in the decoder thread.
- **Bit-perfect path:** when the source rate equals the device rate, every DSP stage is neutral and the volume is 1.0, the render thread passes samples through untouched. Integration tests verify this with hashes.

### 7.2 Real-time rules

- The device callback and render thread do **no allocation, locking, logging, I/O or syscalls** except wait-free ring-buffer access. Enforced in debug/test builds with an allocation guard (`assert_no_alloc`) around `process()`.
- Parameter changes are sent as complete compiled plans through a bounded channel (`try_send`/`try_recv` only) and swapped on the render thread; old plans go back to the control side to be freed. Gains and coefficients glide over 20 ms to avoid clicks (§8).
- Render thread priority: Linux `SCHED_FIFO` via rtkit when available, otherwise nice −11. Android `THREAD_PRIORITY_URGENT_AUDIO`, set through the shim; the cpal AAudio callback thread is already RT.
- Underruns are counted (atomic) and reported in diagnostics, never logged from the callback.

### 7.3 Queue and source resolution

- Queue model: ordered items plus an optional persisted shuffle permutation (turning shuffle off restores the original order, A03 §3). Play-next stack, repeat modes, multiple queues with retention N=15.
- Source resolution for each item, in order: **valid offline file** → **playback cache** → **provider stream** (with transcode parameters from the network policy: Wi-Fi/mobile bitrate, A01 §4.1). Policy lives in `tonearm-app`; `playback` only receives an opener.
- Pre-buffering of the next N tracks into the playback cache over Wi-Fi/mobile per settings (A05).

### 7.4 Android integration

```mermaid
sequenceDiagram
  participant Sys as System / Auto / Wear / BT
  participant Svc as PlaybackService (Kotlin)<br/>MediaLibraryService
  participant P as CorePlayer (Kotlin)<br/>SimpleBasePlayer
  participant FFI as UniFFI
  participant Core as AppCore (Rust)
  participant Out as cpal → AAudio

  Sys->>Svc: bind / onPlay (media button, Auto)
  Svc->>P: handleSetPlayWhenReady(true)
  P->>Svc: request audio focus (AudioFocusRequest)
  P->>FFI: core.play()
  FFI->>Core: Command::Play
  Core->>Out: open stream, start render
  Core-->>FFI: Event::PlayerState(playing, pos, item)
  FFI-->>P: onEvent → invalidateState()
  P-->>Svc: Player.Listener → MediaSession updates
  Svc-->>Sys: notification + session state
  Note over Svc,Core: AudioDeviceCallback → core.set_output(id,type,name)<br/>→ per-output DSP profile switch (A16 §2)
```

- `CorePlayer` extends Media3 `SimpleBasePlayer`. It does not decode audio; it is a facade whose state comes from the core's `PlayerState` events, and whose `handle*` methods forward commands. This gives us Media3's session, notification, Auto/Wear and AVRCP integration for free, while the actual engine is the same Rust engine as on Linux.
- The `MediaLibrarySession.Callback` browse tree (Android Auto tabs and rows, A08) is served by core queries (`browse(node_id, page)`), with artwork through a `ContentProvider` that serves cached images by opaque ID only (fixes the exported-provider concern, A11 §7).
- Audio focus and `BECOMING_NOISY` are handled in Kotlin and translated into core commands (duck = core volume ramp, pause, or resume per the A03 §8 settings).
- **Notification permission denied:** playback still works; the session stays visible to system controls (A13 §3).

### 7.5 Linux integration

- `tonearm-desktop` and `tonearmd` both embed `AppCore` in-process (no daemon split, unlike rev. 1). **Rationale:** simpler. Remote control (Phase 3) already provides out-of-process control, so a second IPC layer (D-Bus control API) is not needed.
- MPRIS is exported by both via `tonearm-linux` (media keys, GNOME/KDE widgets, scrobblers).
- Output via cpal's PipeWire backend (fallback: ALSA `default`). An exclusive ALSA `hw:` mode is a post-v1 item.
- A logind inhibitor lock prevents idle sleep while playing.

### 7.6 Position, seeking and streaming (slice 12)

- **Audible position.** The output tracks frames consumed by the device (`frames_out`) and the frames still in its buffer (cpal playback − callback timestamps, plus half a period). Position and engine notes (`Started`, `Ended`, `Idle`) are released against `heard_frames`, so they follow what is heard. Silence pulled after the last real frame counts as heard, so the end of the queue is still reported. Xruns and device changes are counted, not treated as failures (the backend recovers; rebuilding cost ~300 ms). A watchdog reopens a device that consumes faster than real time.
- **Stale notes.** Notes trail the audio, so a note can describe a state that a newer command has already replaced. The controller drops a `Started` whose slot was reloaded or is no longer current or next. It also drops an `Idle` sent before the latest `Activate` (the render counts activations). The player ignores a `TrackStarted` whose key is older than its latest load, since engine keys only grow.
- **Seeks.** The controller collapses bursts into the last seek. The worker seeks the open decoder in place, with no new request or probe, and keeps only its newest command. The render applies the seek at once: the output fades the audible audio over 5 ms and drops the stale ring (`flush_to`), and DSP state is cleared. The position holds at the target until new audio is heard. During a crossfade, a seek applies to the incoming track. MPRIS emits `Seeked` when a state change carries only the position.
- **Progressive HTTP reader** (`tonearm-sources::http::StreamReader`). A download thread fills a growing buffer from one open-ended Range request, and reads return as soon as their bytes arrive. Memory is bounded: a head cache, 8 MB behind, 48 MB ahead. A far seek cancels the request and restarts at the offset. After a seek, the first request is a 64 KB window, so a FLAC without a seektable bisects on one keep-alive connection. It goes open-ended only when the reader nears the window's end. A cancelled body is drained so its connection returns to the pool. The last 16 KB are fetched in parallel with the first response, so the probe's ID3v1/APE footer reads never move the download. A read waits at most 1 s for the tail, then falls back to a request. Servers without ranges are read sequentially. When the link is shared, a stream far ahead yields it to one about to starve.
- **Stream quality.** Per source: original, or MP3 at 128/192/320 kbps (Subsonic `format`/`maxBitRate`, Jellyfin `/Audio/{id}/stream.mp3`). It is stored in the provider config and meant for slow links. Opus is not offered because symphonia has no Opus decoder.

---

## 8. DSP (`tonearm-dsp`)

`tonearm-dsp` is std-only, `f32` in / `f64` filter state, any channel count (up to 8) and rate. Its parameters are `DspConfig` (`config.rs`): every field has a range, a neutral default and validation, and a fresh profile is bit-perfect. With the `serde` feature a profile is versioned JSON (`version: 1`, missing fields take defaults).

**Signal order** (our decision, UNKNOWNS DSP-02):

| # | Stage | Where | Notes |
|---|---|---|---|
| 1 | ReplayGain | per voice, before the mix (`PlayItem.gain_mb`) | Track/album/auto/prefer modes, preamp, fallback, peak protection; RG2 (−18 LUFS) or R128 (−23 LUFS) reference. Per voice so a crossfade mixes two already-levelled tracks |
| 2 | Skip silence | render thread, before speed | Gapless-safe: only drops frames inside a voice, never at a splice |
| 3 | Speed / pitch | render thread | WSOLA (24 ms Hann frames, 12 ms hop, ±6 ms search) + cubic resampling for pitch; bypassed (bit-exact) at 1.0×/0 st |
| 4 | Preamp | chain | Linked or per channel; "auto" subtracts the EQ's highest boost |
| 5 | EQ | chain | Graphic (5/10/15/31 ISO bands or custom), parametric (≤ 20 RBJ filters), bass boost (90 Hz shelf), bass/treble shelves (150 Hz / 6 kHz), all one cascade of TDF-II biquads |
| 6 | Dynamics | chain | Compressor, expander, gate: stereo-linked peak detector, soft knee, attack/release in the dB domain |
| 7 | Spatial | chain | Crossfeed (Bauer/Linkwitz-style: `L' = L + k·LP(R−L)`, exact on mono), virtualizer (binaural / transaural), M/S width, mono, balance |
| 8 | Volume boost | chain | Up to +15 dB with a tanh soft knee above −1 dB |
| 9 | Limiter | chain, last | Look-ahead (1–10 ms), 4× oversampled true-peak detector (127-tap Kaiser polyphase), sliding minimum + release + box smoothing: the output never exceeds the ceiling |

The engine's transition mixer (gapless splice, crossfade, smart fades, transport fades) runs before stage 2.

**Real time.** `chain(rate, cfg, bypass)` returns a `DspControl` (control side) and a `Chain` (render side). The control side compiles a `Plan` (filter coefficients, smoothed targets) and sends it through a bounded channel with `try_send`; the render thread takes the newest plan with `try_recv` and sends the old one back to be freed, so `process` never allocates, locks or frees. Parameter changes that keep the structure glide in place over 20 ms (coefficients are interpolated linearly, which stays stable because the biquad stability region is convex); structural changes and bypass toggles crossfade between two processors over 30 ms. Bypass with a neutral plan returns the input untouched (bit-exact). Neutral stages are skipped.

**Latency.** Only the limiter adds latency (look-ahead + 15 frames of detector delay). The engine adds it to its position report so events still fire when audio is heard.

**Per output.** The platform names the active output (`cpal:<device>` on desktop; the Android route on phones). `tonearm-app::dsp` keeps one working profile per output (table `dsp_output`) plus named profiles (`dsp_profile`), with a global bypass and a per-output bypass. Switching output applies its settings without a gap.

**Response curve.** `eq::response_curve(cfg, rate, n)` is a pure function (analytic biquad magnitude plus preamp) that UIs call on every edit.

**AutoEQ.** `autoeq::parse` reads `ParametricEQ.txt` (preamp, PK/LS/LSC/HS/HSC/LP/HP/BP/NO/AP, Q or BW) and `GraphicEQ.txt` (mapped to the 31-band layout with auto preamp). Malformed or out-of-range lines are reported and skipped.

**Output format** (A16.8): maximum rate, fixed rate, sample format (with TPDF dither for 16-bit) and resampler quality (32/128/256-tap sinc). Applied when the output is opened.

**CPU** (`cargo run --release -p tonearm-dsp --example cpu`, stereo, 256-frame blocks; % of one core). Every stage on, 10 graphic + 10 parametric bands:

| Machine | 44.1 kHz | 48 kHz | 96 kHz | 192 kHz |
|---|---|---|---|---|
| Desktop x86_64 | 1.1 % | 1.2 % | 2.3 % | 4.6 % |
| Orange Pi 4A (Cortex-A55, aarch64 musl) | 6.7 % | 7.3 % | 14.7 % | 29.3 % |

Per-stage numbers are in the PROGRESS.md slice log. EQ and the limiter are the two largest costs.

One engine on both platforms: we do **not** use Android `audiofx` effects (A16 §1). Behaviour is therefore identical across devices and OEM effect bugs cannot affect it.

---

## 9. Sources and sync

```text
trait Source: Send + Sync {
    fn kind(&self) -> SourceKind;
    fn capabilities(&self) -> Capabilities;      // A01 §4, supported-features table
    async fn test_connection(&self) -> Result<ServerInfo>;
    async fn libraries(&self) -> Result<Vec<RemoteLibrary>>;
    fn sync(&self, mode: SyncMode, cursor: Option<Cursor>) -> BoxStream<Result<SyncBatch>>;
    async fn open(&self, item: &RemoteRef, opts: StreamOpts) -> Result<Box<dyn MediaStream>>; // range-capable
    async fn write_user_data(&self, op: UserDataOp) -> Result<()>;   // ratings, scrobbles
    async fn playlists(&self) -> Result<Vec<RemotePlaylist>>; …
}
```

- **API providers** (Subsonic, Jellyfin, Emby, Plex, Kodi, ABS) map server JSON to `SyncBatch` directly.
- **File providers** (local, SMB, WebDAV, clouds) share one `FileTreeSource` adapter. It handles listing and change detection (size/mtime/etag) and delegates tag extraction to `tonearm-library::scanner`, using lofty over a seekable remote stream with a read-ahead cache. A tag cache keyed by (path, size, mtime) makes interrupted scans resumable (A01 §3.1).
- **Sync** runs as a batched, checkpointed job: each batch is committed in one write transaction with the cursor, so a killed process resumes where it stopped. This is essential for the Android 15 `dataSync` time limit (A13 §4).
- Android local files: SAF tree URIs and MediaStore are accessed through the shim's `ContentIo` callback. Linux local files: `std::fs` plus inotify (optional auto-sync).
- OAuth (clouds, Plex web auth): browser + loopback redirect on Linux; Custom Tabs + app link on Android. Tokens go to `SecretStore`.

---

## 10. Offline cache

- Content-addressed store under the platform cache/data dirs, plus a user-selected export location (SAF tree on Android).
- `download_job` state machine: `queued → running → verifying → done | failed(retry_at) | cancelled`. Exponential backoff with jitter. Range resume when the source supports it.
- Rolling playback cache with an LRU size cap. Permanent offline files are never evicted automatically.
- Optional transcode on download (FFmpeg feature, or server transcode when available).

---

## 11. Casting

- `Renderer` trait with capabilities (`seek`, `gapless`, `volume`, `formats`, `queue_native`).
- **Routing** (A15 §7): direct provider URL if the renderer can reach it and the format is supported; otherwise the **LAN media proxy** serves the item (range-capable, optional on-the-fly transcode). Proxy URLs carry a random 128-bit per-session token, bind only to the active LAN interface, and stop when the cast session ends.
- Discovery runs only while the cast picker is open or a session is active (battery).
- Handoff local ↔ renderer carries queue + position (A15 §9).

---

## 12. Remote control (summary — detailed in PROTOCOL.md)

- Every instance can run a **player endpoint** (advertised via mDNS) and/or act as a **controller**. Sessions are peer-to-peer, authenticated with Noise and pinned keys (PROTOCOL.md §1–§15).
- **Hub (revision 2):** an always-on `tonearmd` on the home server (Orange Pi 4A, ARM64, 4 GB) can take the **hub** role (PROTOCOL.md §16). Devices keep one outbound session to the hub; the hub keeps a **registry** of paired devices, their reachability and last-known state, and **relays** sessions between devices that cannot reach each other directly (Android in the background, other subnets, no multicast). The player stays authoritative for its state; the hub caches it so controllers can show every device at once.
- **Audio never goes through the hub.** A player resolves queue items against its own providers (PROTOCOL.md §8.2) and streams from the source.
- State model: devices, active player, queue (versioned, with diffs), position (timestamp-anchored), volume, shuffle/repeat. Handoff moves the queue and position between players.
- On Android the remote endpoint runs inside the playback FGS only while enabled and the app is active or playing; the hub session lets a backgrounded phone stay reachable without listening for inbound connections.

---

## 13. Threading model (whole process)

| Thread | Owner | Work | Priority |
|---|---|---|---|
| UI main | Compose / Slint | Rendering, user input; never blocks on core | normal |
| tokio workers (2 on Android, `min(4, cores)` desktop) | app | Network, sync orchestration, remote/cast servers, timers | normal |
| tokio blocking pool | app | File I/O, tag parsing, image decode | below normal |
| DB writer | library | All writes, batched transactions | normal |
| DB readers (pool of 3) | library | Queries | normal |
| Decoder ×2 | playback | Demux/decode/resample | normal |
| Render | playback | Mix, stretch, DSP | RT-ish |
| Device callback | cpal | Copy out | RT |

No core call blocks the UI thread. All FFI functions are either `async` or O(1) snapshots.

---

## 14. Battery and background strategy

- **Playing:** one `mediaPlayback` FGS (Android) holding a partial wake lock, plus a Wi-Fi lock only while streaming. AAudio in power-saving performance mode with a large buffer (≈100–200 ms bursts), so the CPU sleeps between callbacks.
- **Paused:** release wake and Wi-Fi locks immediately. Stop the FGS after 10 minutes paused (configurable) but keep the session for media resumption.
- **Sync/downloads:** a `dataSync` FGS only for user-initiated or auto-after-sync work, checkpointed. Periodic background sync (opt-in) uses WorkManager with network and charging constraints. No boot receiver.
- **Discovery** (mDNS/SSDP) only while the picker is open, a session is active, or the remote server is enabled. The multicast lock is held for the same span.
- **Smart-fade waveform analysis** and auto image cache are opt-in and run only while charging or on Wi-Fi (A16 §5, A01 §2).
- **Battery-optimisation check:** an in-app status card with a deep link to system settings (A13 §6).
- Linux: an idle-inhibit lock only while playing. The headless daemon runs as a `systemd --user` service (`Restart=on-failure`).

---

## 15. Build, packaging and CI

### 15.1 Android pipeline

```mermaid
flowchart LR
  src[Rust workspace] -->|cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64<br/>-p tonearm-ffi --release| so[libtonearm_ffi.so x3]
  src -->|uniffi-bindgen generate --library| kt[Kotlin bindings]
  so --> jni[android/bindings/src/main/jniLibs]
  kt --> bind[android/bindings/src/main/kotlin]
  jni & bind --> gradle[Gradle :app assembleRelease]
  gradle --> apk[APK / AAB per ABI]
```

- NDK **r30** (installed: 30.0.16248370), API level 26 for the Rust target (`cargo ndk --platform 26`).
- App `minSdk` **26** (AAudio and Media3 baseline, wider reach than the reference app's 32), `targetSdk` **36**.
- ABIs: `arm64-v8a` (primary), `armeabi-v7a` (older devices and some TV boxes), `x86_64` (emulators, Chromebooks). The `armv7-linux-androideabi` Rust target still has to be installed (`rustup target add armv7-linux-androideabi`).
- Gradle drives cargo via a `buildRust` task (Exec), so Android Studio builds just work. Release builds use `-C lto=thin -C codegen-units=1`, `strip = true`, `panic = "abort"` across the FFI boundary. UniFFI catches panics as errors.
- FFmpeg on Android is built once per ABI with a pinned, LGPL-only configure (audio decoders only) by a script under `tools/ffmpeg-android/`. It ships as shared libraries. Feature `ffmpeg` is off until that slice.

### 15.2 Linux

- `cargo build -p tonearm-desktop` (Slint) needs `libfontconfig-dev`, `libxkbcommon-dev` and the Wayland/X11 client libraries; the audio engine needs `libasound2-dev`. On Debian 13: `sudo apt install libfontconfig-dev libxkbcommon-dev libasound2-dev libwayland-dev libx11-dev libdbus-1-dev`. (This machine lacks `libfontconfig-dev`; a local pkg-config shim pointing at the runtime library is used until it is installed.)
- Packaging: Flatpak for the desktop app; `.deb` and a static `aarch64` build for `tonearmd` (Raspberry Pi OS).

### 15.3 CI (GitHub Actions, once a remote exists)

| Job | Steps |
|---|---|
| `lint` | `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings` |
| `test-linux` | `cargo test --workspace` (headless: cpal `null`/fake output in tests), `cargo deny check` (licences/advisories) |
| `android-cross` | Install NDK r30 + `cargo-ndk`, build `tonearm-ffi` for 3 ABIs, generate bindings, `./gradlew :app:assembleDebug lint` |
| `pi-cross` | `cargo build -p tonearmd --target aarch64-unknown-linux-gnu` (cross or zig linker) |
| `docs` | Mermaid render check of `*.md` |

Instrumented Android tests (emulator) run nightly, not per commit, to keep CI fast.

---

## 16. Delivery slices mapped to crates and phases

Revision 2 groups the slices into the owner's phases. Within a phase, slices run in the order listed.

| # | Slice | Phase | Crates touched | Exit test |
|---|---|---|---|---|
| 1 | Core model + database | 1 | core, library | migrations from empty; CRUD + FTS search tests |
| 2 | Local source + scanner | 1 | library, sources(local) | scan fixture tree; tags → rows; rescan is a no-op |
| 3 | Playback engine | 1 | playback | decode fixtures; gapless splice sample-exact; null-sink timing |
| 4 | Queue + app facade | 1 | app, library | queue persistence across restart; shuffle restore; play-next; repeat; history thresholds |
| 5 | Linux desktop | 1 | desktop, linux | browse + play + queue + MPRIS on a fixture library |
| 11 | Remote control + hub | 1 | remote, app, tonearmd | two in-process instances: pair, control, handoff; same through a hub relay |
| 4b | Playlists | 1 | library, app | M3U import/export; playlist CRUD |
| 6 | Android shell | 2 | ffi, android/ | emulator: play, notification, lock screen, background |
| 12 | Android Auto / Wear / widgets / TV | 3 | android/ | DHU + emulator checklists |
| — | Windows desktop | 4 | desktop, windows shim | same checklist as slice 5 on Windows (SMTC instead of MPRIS) |
| 7 | Remaining sources | after 1 | sources | wiremock contract tests per provider + docker smoke tests |
| 8 | Offline cache | after 1 | cache | download/resume/evict tests |
| 9 | DSP | after 1 | dsp | null tests, filter responses, RG modes |
| 10 | Casting | after 1 | cast | UPnP against a reference renderer (gmrender-resurrect); Cast against a real device (manual) |

Phase 1's definition of done is the checklist at the top of `PROGRESS.md`.

---

## 17. Cross-cutting

- **Errors:** each crate has its own error enum. `tonearm-app` maps them to stable `ErrorCode`s for the UIs and the remote protocol. Messages are localised in the UI, not the core.
- **Logging:** `tracing` with a redaction layer (URLs lose query strings and credentials, tokens are hashed). A ring-buffer log is exportable for support (A10 §F10.9).
- **Localisation:** UI strings in each frontend (Android resources / gettext). The core emits codes and template data only.
- **Testing:** unit tests per crate; `tonearm-testkit` generates audio fixtures at test time (sine, silence, gapless pairs, tagged files written with lofty), so no binary fixtures are committed. HTTP providers are contract-tested with wiremock. Optional docker-compose test servers (Navidrome, Jellyfin) run for nightly runs and for UNKNOWNS recipe R6.
- **Security:** no unauthenticated network listeners. Remote and proxy endpoints follow PROTOCOL.md / §11. The automation intent API on Android is opt-in and protected by a signature permission or a per-app allow-list (A11 §7).

---

## 18. Open decisions (need the owner)

1. **Product name** (replaces the `tonearm` codename) and **application licence** (GPL-3.0, MPL-2.0 or Apache-2.0/MIT). The licence affects whether GPL libraries could ever be used. The current choices avoid them, so any licence works.
2. **Distribution channels** for Android: Play Store, F-Droid, or both. This affects whether GMS-dependent features (Cast SDK, Play billing) may ever be used. The design above is GMS-free.

Defaults if not decided before Phase 4 slice 1: keep the codename and license the code **MPL-2.0** (compatible with symphonia's MPL and permissive deps; a file-level copyleft that still allows app-store distribution).
