# PROGRESS

Maps every feature in the functional specification and in `PROTOCOL.md` to its delivery
slice (ARCHITECTURE.md §16) and status.

**Status values**

- **not started**
- **partial**: some code and tests exist; the Notes column says what is missing.
- **done**: implemented with unit/integration tests passing on Linux.
- **verified**: done, plus checked against real hardware, servers or the relevant UNKNOWNS experiment.

Feature IDs come from each area's feature index. Areas without one (01, 02, 14, 16) use section-based IDs defined here.

Scope (owner, 2026-12-10): media sources limited to Navidrome/Subsonic and Jellyfin; the rest are parked (CLAUDE.md).

Last updated: 2026-12-11. Phase 1 is code-complete. D7 (two machines with real audio) was run by hand on 2026-12-11: phone → desktop control through the owner's hub, with play, seek, a seek drag, next and previous checked over MPRIS. Still open: `--player` on the Pi.

**Release 0.3.0** (2026-12-11): playback fixes and fast stream start (slice 12): audible position, distortion fixes in the DSP chain, progressive streaming with instant seeks, stale-note races after quick skips, per-server MP3 stream quality, Android playback logging and an audio-focus fix. Signed APK and static hub binaries on the [GitHub release](https://github.com/YuriDrak/tonearm/releases/tag/v0.3.0); notes in `docs/release-notes/0.3.0.md`.

**Release 0.2.0** (2026-12-11): queue ownership and reliable remote commands, sharing servers between devices, the hub's `tonearmd pair` / Docker / self-hosting guide, streaming read-ahead with playback priority, the desktop UI rebuild and its graphic EQ. Signed APK and static hub binaries (aarch64, x86-64) on the [GitHub release](https://github.com/YuriDrak/tonearm/releases/tag/v0.2.0); notes in `docs/release-notes/0.2.0.md`.

**Release 0.1.0** (2026-12-10): first public release. Signed Android APK attached to the
[GitHub release](https://github.com/YuriDrak/tonearm/releases/tag/v0.1.0); signing and the
release checklist are in `docs/releasing.md`.

## Phase 1 — Linux desktop client (definition of done)

Owner's brief, 2026-12-10. Phase 2 (Android), 3 (Android Auto) and 4 (Windows) do not start until every box below is ticked. Slices: ARCHITECTURE.md §16.

| # | Check (how it is verified) | Status |
|---|---|---|
| D1 | `tonearm-desktop` builds and starts on Linux; adds a music folder, scans it, and browses albums, artists, tracks and search results (manual run + UI-model tests) | done: Slint app (`tonearm` binary), offscreen UI smoke test, `snapshot` example renders every page to PNG; started on KDE/Wayland with the default PipeWire device |
| D2 | Plays gaplessly with play/pause/seek/next/previous/volume (engine tests done; end-to-end in the app) | done: engine + player tests; transport bar in the desktop UI |
| D3 | Queue: add, play next, move, remove, clear, shuffle with restorable order, repeat off/all/one; queue and position survive a restart (app tests) | done: core tests + queue page in the desktop UI |
| D4 | Play history and play/skip counts recorded with thresholds (app tests) | done (`tonearm-app` tests) |
| D5 | MPRIS: media keys and desktop widgets control playback and show metadata (`playerctl` script) | done: `tonearm-linux::mpris`, D-Bus integration test on a private bus (CI too); registered live on KDE |
| D6 | `tonearmd` cross-builds for aarch64 and runs as hub (and optionally player) on the Orange Pi 4A (CI build + manual run on the board) | done for the hub: static aarch64 build runs on the Orange Pi 4A (Debian 12, 2 GB) as a lingering systemd user service; 1.7 MB RSS; SIGUSR1 opens pairing. Player mode (`--player`, native build on the board) not run yet |
| D7 | Desktop pairs with the hub and with another instance; controls a remote player directly **and** through the hub relay; handoff moves queue and position (in-process protocol tests + manual two-machine run) | done in code (app + UI tests); verified live against the Pi hub with `hub-check`: pairing, registry, relayed control (≈4 ms round trips, session open ≈107 ms). **Needs the owner:** desktop ↔ another machine with real audio |
| D8 | Playlists: create, edit, M3U import/export (library tests) | done: schema v3 playlists (entries keep path/title outside the library), M3U/M3U8 parser+writer, import/export/save-queue in the app, Playlists page; library, app and UI tests |
| D9 | CI green: fmt, clippy, tests, Android cross-build, aarch64 cross-build | done: green on GitHub Actions (run 48660384435, 2026-12-10) — lint, test-linux (incl. D-Bus and the 20k-track run), android-cross and pi-cross |

### Waiting on the owner

1. ~~**D6** Run the hub on the Orange Pi~~ done 2026-12-10 (user service, see docs/self-hosting.md). Still open: `--player` on the board.
2. **D7** Two-machine run: desktop ↔ another desktop or the Pi, directly and through the hub (Devices page).
3. `sudo apt install libfontconfig-dev` removes the local pkg-config shim (see Blockers).
4. **Slice 12, desktop (KDE/Wayland, PipeWire):** play a few albums with `RUST_LOG=tonearm_playback=debug,tonearm::transport=info tonearm`; the position should match what is heard (seek to 1:00 and compare), and the log should show no `clock fault` lines. Note any `xrun` lines.
5. **Slice 12, phone:** install the new APK; run `adb shell setprop debug.tonearm.verbose 1`, restart the app and keep `adb logcat -s tonearm.pb tonearm` running; when play snaps back to pause, send the log. Afterwards `adb shell setprop debug.tonearm.verbose ""`. Compare first audio of an original FLAC with MP3 192 (Settings → Servers and music → tap the server) on mobile data. The phone is set to Original quality.

## Phase 2 — Android app (started 2026-12-10)

Owner's choice: Kotlin + Jetpack Compose UI, Media3 playback service, UniFFI bindings (`tonearm-ffi`) to the Rust core. Build: `scripts/build-android.sh` (APK in `android/app/build/outputs/apk/`).

| # | Item | Status |
|---|---|---|
| P2.1 | `tonearm-ffi`: library, playback, queue, sources (Navidrome/Jellyfin) and change callbacks over UniFFI; JNI hook giving cpal the app context (AAudio) | done (builds for arm64-v8a and x86_64) |
| P2.2 | Gradle project `android/`: Compose UI (library, album, search, queue, servers, now-playing bar) | first version; installed on the owner's phone (Android 16, arm64): starts, loads the core, opens AAudio, registers the media session |
| P2.3 | Media3 `MediaSessionService` with `CorePlayer` (SimpleBasePlayer facade): notification, lock screen, Bluetooth/headset controls | first version |
| P2.4 | Remote control (pair with the hub and other devices) on Android | first version: bindings (start, pair, devices, hub status, control, play here/there) with a host test (hub + phone core + desk core); Devices tab and controlling banner; multicast lock for mDNS. On the owner's phone: endpoint listening on 47130 and reachable from the desktop and the Pi. Pairing across the owner's two subnets goes through the hub |
| P2.5 | Local music on the phone (MediaStore / SAF) | first version: READ_MEDIA_AUDIO, MediaStore finds the top-level folders with music, the core's folder scanner reads them; untested on the device (needs the owner to grant the permission) |
| P2.6 | Artwork, settings, audio focus policy, Android Auto (phase 3) | artwork done (lists, album page, now playing, media notification/lock screen); DSP bindings done (`tonearm-ffi::dsp`); settings UI done (P2.10–P2.11); audio focus done in the service (request on play, pause on loss, pause/resume on transient loss, duck ×0.2, pause on becoming noisy), not yet exercised on the device; Android Auto is phase 3 |
| P2.7 | UI rebuild: design record, tokens, theme (`docs/android-ui.md`) | done in code: OKLab tonal palettes with an AA-contrast unit test (36 hues × 3 chromas × light/dark), dynamic colour with an amber fallback, art-derived Now Playing scheme, scallop shapes, own icon set, spring motion tokens with reduced-motion snaps, haptics; edge-to-edge, adaptive launcher icon |
| P2.8 | Navigation: bar (compact) / rail (medium+) / list-detail (expanded), per-tab back stacks, predictive back | done in code; not yet checked on a device |
| P2.9 | Library screens: Home, Library (5 tabs, sort, grid/list), album/artist/playlist/genre pages, instant grouped search with recent searches; loading/empty/error-with-retry/offline states | done in code; not yet checked on a device |
| P2.10 | Now Playing: shared cover from the mini player, drag-down dismiss, groove seek bar with buffering, transport, shuffle/repeat, output chip, queue sheet (drag reorder, swipe remove, TalkBack actions, save as playlist), sleep timer | done in code; not yet checked on a device |
| P2.11 | Sound on Android: hub (profiles, bypass, curve, AutoEQ import), graphic EQ (handles over the live curve, 5/10/15/31 bands, presets, tone, preamp), parametric, dynamics, spatial, ReplayGain, speed/pitch/skip silence/transitions; the active audio route selects the per-output profile | done in code; not yet checked on a device |
| P2.12 | Servers (Navidrome/Jellyfin, phone music with permission rationale), Devices (pairing, control, play there), Settings (theme, dynamic colour) | done in code; not yet checked on a device |

## Blockers

| Since | Blocker | Workaround |
|---|---|---|
| 2026-12-10 | `libfontconfig-dev` is not installed (no sudo in the agent's shell); Slint links fontconfig | Local pkg-config shim in `~/.local/share/tonearm-devshim` (set `PKG_CONFIG_PATH` to its `pkgconfig/`). Owner: `sudo apt install libfontconfig-dev` removes the need |

## Summary

| Status | Count |
|---|---|
| verified | 0 |
| done | 21 |
| partial | 34 |
| not started | 100 |

Done features so far: the remote protocol (R1–R7), the hub extension (R11) and audio processing (A16, F3.4, F3.5). Partial features are the storage and query foundations from slice 1, the local source from slice 2 and the playback engine from slice 3.

---

## A01 — Media sources (slices 2, 7)

| ID | Feature | Slice | Status | Notes |
|---|---|---|---|---|
| A01.1 | Provider model: kinds, flags, order, config, secret reference | 1 | partial | Storage + CRUD + reorder done (`tonearm-library`); secret store and wizard pending |
| A01.2 | Libraries per provider (music/audiobook, exclude, auto-cache) | 1 | partial | Storage, flags and visibility filtering done |
| A01.3 | Shared tag-parser options for file providers | 2 | partial | Done: artist/genre separators, ignore MBIDs, prefer Year tag, ignore explicit, split albums by folder/MBID, exclude folders, min duration, clear tag cache, stable date added. Missing: tag ratings as user ratings, artist tag as display artist, encoding time as date added, album-version split, scrape/thumbnail options |
| A01.4 | Local device: folders (SAF) / MediaStore modes | 2, 6 | partial | Linux folder mode done (`tonearm-sources::local`): incremental, cancellable, batch-committed, safe on unavailable roots. Android SAF/MediaStore via shim in slice 6; auto sync (inotify) not started |
| A01.5 | SMB v2/v3 | 7 | partial | Parked by the owner (2026-12-10, CLAUDE.md); not in the UI. Existing code: Pure-Rust smb client (feature `smb`, Android build ok): share + sub-folder + extra folders, NTLM user/password (anonymous refused), recursive listing with size+mtime change detection, tags and playback through positional reads (`smb://` locators). **Not verified**: no SMB server available; opt-in test `TONEARM_SMB_TEST` for a real share |
| A01.6 | WebDAV | 7 | partial | Parked by the owner (2026-12-10, CLAUDE.md); not in the UI. Existing code: PROPFIND Depth 1 walk (Nextcloud/Apache listings), Basic auth, size+mtime change detection, tags read over HTTP ranges, exclusions, removals only after complete listings, streams; fake-server tests. Missing: Digest auth, pCloud refusal message; not run against a real server |
| A01.7 | Cloud drives (Google Drive, OneDrive, Dropbox, Box, pCloud) | 7 | not started | Parked by the owner (2026-12-10, CLAUDE.md); not in the UI. |
| A01.8 | Subsonic / OpenSubsonic / Navidrome | 7 | done | Token/legacy auth, API >= 1.13 check, search3 fast sync per music folder, compatibility mode, OpenSubsonic fields, download/stream with optional transcoding. Verified against the owner's Navidrome 0.64.2 (10 tracks synced, 4 played via stored credentials). Missing: playlists, scrobbling, extra metadata fetch |
| A01.9 | Jellyfin (incl. Quick Connect) | 7 | partial | Login, Quick Connect API, music/audiobook views with exclusions, sync, streams; fake-server tests. Missing: Quick Connect in the UI, playlists, progress reporting; not run against a real server |
| A01.10 | Emby | 7 | partial | Parked by the owner (2026-12-10, CLAUDE.md); not in the UI. Existing code: Same module as Jellyfin (Emby header and listing path); fake-server tests; not run against a real server |
| A01.11 | Plex (web auth, Home, Full sync) | 7 | partial | Parked by the owner (2026-12-10, CLAUDE.md); not in the UI. Existing code: Token auth, plex.tv PIN sign-in and server list (API), music sections, paged tracks, part streams; fake-server tests. Missing: PIN flow and Home users in the UI, favorites-as-rating, Full sync extras; not run against a real server |
| A01.12 | Kodi | 7 | partial | Parked by the owner (2026-12-10, CLAUDE.md); not in the UI. Existing code: JSON-RPC (Kodi 19+ check), paged AudioLibrary.GetSongs, /vfs/ streams with Basic auth; fake-server tests. Missing: Zeroconf discovery, prefer song thumbnail; not run against a real server |
| A01.13 | Audiobookshelf | 7 | partial | Parked by the owner (2026-12-10, CLAUDE.md); not in the UI. Existing code: Login token, book libraries as audiobooks (authors as artists, narrators as performers, one track per audio file), streams, progress report API; fake-server tests. Missing: progress sync wired to playback, playlists; not run against a real server |
| A01.14 | Sync engine: full/differential, triggers, checkpointing | 2, 7 | partial | Local: differential vs full, resumable batches, removals, pruning, sync state and report. Shared Ingest (batched upserts, removals only after complete listings) used by network providers. Triggers/scheduling pending |
| A01.15 | Provider playlists: import and sync modes | 4, 7 | not started | |
| A01.16 | Global filter (providers, libraries, playable-only, offline-only) | 1, 8 | partial | Provider, media-kind and favourites filters done; offline/playable filters wait for slice 8 |

## A02 — Library, metadata, search

| ID | Feature | Slice | Status | Notes |
|---|---|---|---|---|
| A02.1 | Library surfaces (home, library, album/artist/genre pages, files) | 5, 6 | partial | Queries for album list/detail, artists, genres, artist tracks done; UI pending |
| A02.2 | Metadata model (multi-artist roles, genres, ReplayGain, format, MBIDs) | 1, 2 | partial | Model, storage and tag extraction done (lofty: FLAC, MP3, Ogg Vorbis, Opus, MP4/AAC/ALAC, WAV, AIFF, APE, WavPack, MPC, DSF). Gaps: explicit flag in Vorbis comments, QuickTime `mdta` metadata |
| A02.3 | Identity and merge rules (album split keys, name keys) | 1 | partial | Per-provider merge done; cross-provider duplicate handling open (UNKNOWNS SRC-14) |
| A02.4 | Database and caches | 1 | partial | Schema v1 + migrations done; cache tables in later slices |
| A02.5 | Search | 1 | partial | FTS5 prefix/accent-insensitive search over tracks/albums/artists done; search-page options pending |
| A02.6 | Filters: quick filter, smart filters | 4 | not started | |
| A02.7 | Sorting (article-aware, per view) | 1 | partial | Sort keys and album/track sorts done; per-view persistence pending |
| A02.8 | Display modes and list configuration | 5, 6 | not started | |
| A02.9 | Artwork and online scraping | 7 | partial | Album covers: embedded pictures, folder images, Navidrome getCoverArt, Jellyfin primary images; scaled JPEG disk cache with a day-long negative cache; shown in desktop and Android lists, album page, now playing and the media notification. Missing: artist images, online scraping |

## A03 — Playback (slice 3)

| ID | Feature | Slice | Status | Notes |
|---|---|---|---|---|
| F3.1 | Playback engine and source resolution | 3 | partial | Engine done (`tonearm-playback`): 2 decoder slots, ≈3 s pre-buffer, wait-free render thread, `MediaOpener` trait with local `FileOpener`, events for start/end/duration/errors/need-next. Source resolution policy (offline → cache → stream) waits for slices 4 and 8 |
| F3.2 | Queue model, operations, multiple queues | 4 | partial | `tonearm-app::PlayQueue` + player: replace, insert next/end/index, remove (current moves on), move, clear, shuffle with restorable original order, repeat off/all/one, stable uids and protocol deltas; the last 15 queues saved (schema v2) and the active one restored with its position. Missing: switching between saved queues in the UI, queue cleanup options |
| F3.3 | Output routing, USB DAC, DSD, bit-perfect | 3 | partial | Default device via cpal (PipeWire/Pulse/ALSA on Linux, AAudio on Android; arm64 build checked); engine renders at the device rate, resampling once (rubato). Pass-through at native rate is bit-exact (capture tests). The output reopens the current default device when the stream fails (headphones connected/disconnected, device removed). Device selection and USB DAC pending |
| F3.4 | DSP, equalizer, AutoEQ, ReplayGain | 9 | done | `tonearm-dsp` chain in the render thread; ReplayGain per voice; per-output and named profiles; desktop Sound page; Android bindings. See A16 |
| F3.5 | Fades, crossfade, smart fades, gapless | 3, 9 | done | Sample-exact gapless splice; crossfade with curves where both fades end together; no crossfade into items that disallow it (sequential albums); mix-only via the Flat curve; short fades on start/pause/resume/seek; fade-out before stop/skip/seek (commands wait for the fade); smart fades from an RMS envelope (whole-file analysis for local files, in-stream otherwise) |
| F3.6 | Speed/pitch, chapters, audiobooks | 3 | partial | Speed 0.5–3× and pitch ±12 st (WSOLA, position and events stay in source time); skip silence with an audiobooks-only mode. Missing: chapters, per-book speed |
| F3.7 | Media session, notification, headset, audio focus | 5, 6 | partial | Linux: MPRIS 2 (Root + Player: transport, seek, SetPosition, loop, shuffle, volume, metadata, Raise/Quit). Android Media3 session in phase 2 |
| F3.8 | Renderers and casting | 10 | not started | See A15 |
| F3.9 | Now Playing UI and sleep timer | 5, 6 | not started | |
| F3.10 | History, resume, user-data sync | 1, 3 | partial | Play/skip thresholds applied on every item end (`history::outcome`), counters and events written; queue position saved and restored. Missing: per-track resume points for long tracks/audiobooks, provider user-data sync |
| F3.11 | Reliability and error recovery | 3 | partial | Open/decode errors reported; unresolvable items marked `unavailable` and skipped; failed items skipped until 5 in a row; a next item that arrives too late for gapless still plays. Missing: retry with backoff for network sources |

## A04 — Playlists and mixes (slice 4)

| ID | Feature | Slice | Status | Notes |
|---|---|---|---|---|
| F4.1 | Playlist model and creation | 4 | partial | Playlists with ordered entries (library tracks or path+title), create/rename/delete, add/remove/move; Playlists page. Missing: folders, artwork, sort options |
| F4.2 | Playlist kinds and sync modes | 4, 7 | not started | |
| F4.3 | Editing, import, export, provider sync | 4 | partial | M3U/M3U8 import (EXTINF, relative paths, Windows separators, file:// and stream URLs) and export (relative paths), save queue as playlist. Missing: provider playlist sync, other formats (PLS, XSPF) |
| F4.4 | Smart playlists | 4 | not started | |
| F4.5 | Playlist tags | 4 | not started | |
| F4.6 | Personal, instant, decade, album, track mixes | 4 | not started | |
| F4.7 | Radio mixes and Internet radio | 4 | not started | |
| F4.8 | Weighted shuffle vs standard random | 4 | not started | |
| F4.9 | Smart Queue | 4 | not started | |
| F4.10 | Smart Flow | 7 | not started | Needs Plex Sonic Analysis |
| F4.11 | Provider collections | 7 | not started | |

## A05 — Offline cache (slice 8)

| ID | Feature | Slice | Status |
|---|---|---|---|
| F5.1 | Cache types | 8 | not started |
| F5.2 | Manual offline cache / download | 8 | not started |
| F5.3 | Automatic offline rules | 8 | not started |
| F5.4 | Provider-wide automatic offline cache | 8 | not started |
| F5.5 | Download queue and manager | 8 | not started |
| F5.6 | Storage location and export | 8 | not started |
| F5.7 | Download quality and transcoding | 8 | not started |
| F5.8 | Network policy | 8 | not started |
| F5.9 | Offline status, filters, automatic offline mode | 8 | not started |
| F5.10 | Cleanup and eviction | 8 | not started |
| F5.11 | Image cache | 8 | not started |
| F5.12 | Interaction with playback and sync | 8 | not started |

## A06 — Lyrics and enrichment

| ID | Feature | Slice | Status |
|---|---|---|---|
| F6.1 | Lyrics sources and caching | 7 | not started |
| F6.2 | Synced lyrics and auto-scroll | 5, 6 | not started |
| F6.3 | Karaoke, word sync, translations | 5, 6 | not started |
| F6.4 | Lyrics screen configuration | 5, 6 | not started |
| F6.5 | Bluetooth lyrics | 12 | not started |
| F6.6 | Chapters and lyrics-or-chapters mode | 3 | not started |
| F6.7 | Artist biographies and scraping | 7 | not started |
| F6.8 | Artist information folder (NFO) | 2 | not started |
| F6.9 | Artwork enrichment | 7 | not started |
| F6.10 | Custom tag parser | 2 | partial | Tag mapping incl. roles, ReplayGain/R128, MBIDs, BPM, ISRC; CUE sheets, lyrics files and NFO pending |
| F6.11 | Custom string templates | 5 | not started |
| F6.12 | Provider-specific enrichment | 7 | not started |

## A07 — Interface, themes, widgets

| ID | Feature | Slice | Status |
|---|---|---|---|
| F7.1 | App shell and navigation | 5, 6 | partial (desktop sidebar/rail, Android bar/rail; no customisation) |
| F7.2 | Theme, colours, typography | 5, 6 | partial (light/dark/system, art colour, text size on desktop; dynamic colour on Android) |
| F7.3 | Application styles and profiles | 5, 6 | not started |
| F7.4 | Home page configuration | 5, 6 | not started |
| F7.5 | Library page configuration | 5, 6 | not started |
| F7.6 | Detail-page configuration | 5, 6 | not started |
| F7.7 | Media lists and display modes | 5, 6 | partial (album grid/list and sort) |
| F7.8 | Now Playing customisation | 5, 6 | not started (fixed Now Playing view on both clients) |
| F7.9 | Gestures, drag-and-drop, multi-select | 5, 6 | not started |
| F7.10 | Home-screen widgets | 12 | not started |
| F7.11 | App shortcuts | 12 | not started |
| F7.12 | Advanced display, accessibility, localisation | 5, 6 | not started |

## A08 — Android Auto, Automotive, Wear

| ID | Feature | Slice | Status |
|---|---|---|---|
| F8.1 | Media browser service and session | 6 | not started |
| F8.2 | Android Auto tabs and rows | 12 | not started |
| F8.3 | Android Auto display styles | 12 | not started |
| F8.4 | Android Auto search and voice | 12 | not started |
| F8.5 | Notification and media-button actions | 6 | not started |
| F8.6 | Android Automotive OS | 12 | not started |
| F8.7 | Driving restrictions | 12 | not started |
| F8.8 | Wear OS integration | 12 | not started |
| F8.9 | Automation control via the API | 12 | not started |
| F8.10 | Troubleshooting / compatibility options | 12 | not started |

## A09 — User data and integrations

| ID | Feature | Slice | Status | Notes |
|---|---|---|---|---|
| F9.1 | Play event capture and thresholds | 1, 3 | partial | Event storage and threshold settings done; capture in the engine pending |
| F9.2 | Counts, last played, resume points, ratings, favourites | 1 | partial | Storage and update rules done (monotonic last-played, rating range) |
| F9.3 | Provider user-data sync | 7 | not started | |
| F9.4 | Provider-side scrobbling | 7 | not started | |
| F9.5 | Statistics | 7 | not started | |
| F9.6 | Recently/most played, rediscover | 5 | not started | |
| F9.7 | External scrobbler compatibility | 5, 6 | not started | |
| F9.8 | Broadcast API / automation | 12 | not started | Must be opt-in or permission-protected (A11 §7) |
| F9.9 | User-data migration, import/export | 8 | not started | |
| F9.10 | Data removal and privacy | 8 | not started | |

## A10 — Settings, profiles, backup

| ID | Feature | Slice | Status | Notes |
|---|---|---|---|---|
| F10.1 | Settings shell and tree | 5, 6 | not started | |
| F10.2 | Settings storage and defaults | 1 | partial | Typed keys with defaults, validation, scope and reset done; more keys per slice |
| F10.3 | Application styles | 5, 6 | not started | |
| F10.4 | Application profiles | 8 | not started | |
| F10.5 | Backup creation | 8 | not started | |
| F10.6 | Restore | 8 | not started | |
| F10.7 | Import/export (themes, styles, playlists, EQ, certs) | 8 | not started | |
| F10.8 | Database and cache maintenance | 8 | not started | `Database::check` exists |
| F10.9 | Diagnostics and support logs | 8 | not started | |
| F10.10 | Settings PIN | 8 | not started | |
| F10.11 | Privacy, analytics, crash reporting | 8 | not started | No telemetry by default |
| F10.12 | About, changelog, support | 5, 6 | not started | |
| F10.13 | Generated-file management | 8 | not started | |

## A13 — Permissions and background

| ID | Feature | Slice | Status |
|---|---|---|---|
| F13.1 | Declared permissions | 6 | not started |
| F13.2 | Runtime permission flows | 6 | not started |
| F13.3 | Foreground services and channels | 6 | not started |
| F13.4 | Broadcast entry points | 6, 12 | not started |
| F13.5 | Battery optimisation guidance | 6 | not started |
| F13.6 | Process death, restore | 3, 6 | not started |
| F13.7 | Exported surface hardening | 6, 12 | not started |

## A14 — Android TV

| ID | Feature | Slice | Status |
|---|---|---|---|
| A14.1 | Leanback launcher, banner, TV manifest | 12 | not started |
| A14.2 | D-pad focus layout and overscan | 12 | not started |
| A14.3 | MediaStore-only local provider on TV | 12 | not started |

## A15 — Casting (slice 10)

| ID | Feature | Slice | Status |
|---|---|---|---|
| F15.1 | Renderer model and selection | 10 | not started |
| F15.2 | Chromecast | 10 | not started |
| F15.3 | UPnP / DLNA | 10 | not started |
| F15.4 | Sonos | 10 | not started |
| F15.5 | Remote Media Center (Kodi) | 10 | not started |
| F15.6 | Media routing and LAN proxy | 10 | not started |
| F15.7 | Renderer settings | 10 | not started |
| F15.8 | Session lifecycle | 10 | not started |
| F15.9 | Processing while casting | 10 | not started |

## A16 — Audio processing (slice 9)

| ID | Feature | Slice | Status | Notes |
|---|---|---|---|---|
| A16.1 | Per-output profiles and bypass | 9 | done | One working profile per output (`dsp_output`, migration 0005) plus named profiles (`dsp_profile`), Saved/Modified status, global and per-output bypass; switching applies without a gap (30 ms crossfade). Desktop keys outputs as `cpal:<device>`; Android route keys come with the UI rebuild |
| A16.2 | ReplayGain and normalisation | 9 | done | Track / album / auto (album when played in order) / prefer modes, preamp, untagged fallback, peak protection, RG2 or R128 reference; applied per voice before the mix |
| A16.3 | Preamp, graphic EQ, parametric EQ, AutoEQ import | 9 | done | RBJ TDF-II biquads (f64 state), 5/10/15/31/custom graphic bands with presets, ≤ 20 parametric filters, auto preamp, AutoEQ ParametricEQ.txt and GraphicEQ.txt import, pure response-curve function; filters match the analytic response within 0.1 dB |
| A16.4 | Compressor, limiter, expander, gate | 9 | done | Soft-knee stereo-linked dynamics; look-ahead limiter with 4× true-peak detection that never exceeds the ceiling (test on band-limited noise, 4× reference meter) |
| A16.5 | Bass boost, virtualizer, crossfeed, mono, volume boost | 9 | done | Bass boost and tone shelves, binaural/transaural virtualizer, Bauer/Linkwitz-style crossfeed (exact on mono), M/S width, mono, balance, soft-clipped volume boost |
| A16.6 | Skip silence | 9 | done | −55 dBFS for ≥ 20 ms, keeps 400 ms; never crosses a gapless splice; Off / On / Audiobooks only |
| A16.7 | Transitions: fades, crossfade curves, smart fades | 3, 9 | done | Curves (Linear, Smooth/equal-power, Bungee, Flat, Disabled), crossfade and transport fades; fade-out before stop/skip/seek; smart fades trim silent edges from an RMS envelope analysed ahead |
| A16.8 | Output format stage (max rate, fixed format, resampling) | 3 | done | Maximum rate, fixed rate, sample format (TPDF dither for 16-bit), resampler quality (32/128/256-tap sinc); applied when the output opens |
| A16.9 | Speed and pitch | 3 | done | WSOLA 0.5–3× and ±12 semitones; bit-exact bypass at 1.0×; duration and pitch checked on testkit sweeps |

## R — Remote control (PROTOCOL.md; new feature, not in the reference app)

| ID | Feature | Slice | Status | Notes |
|---|---|---|---|---|
| R1 | Discovery (mDNS advertise/browse, manual entry) | Phase 3 | done | Round-trip test passes on this machine (ignored in CI) |
| R2 | Identity, code pairing (SPAKE2 + Noise XXpsk3), pinning, revoke | Phase 3 | done | QR pairing specified, not implemented |
| R3 | Encrypted sessions, versioning, errors, keepalive, limits | Phase 3 | done | |
| R4 | Shared state: deltas, paging, replicas, clock offset | Phase 3 | done | |
| R5 | Commands, grants, optimistic concurrency | Phase 3 | done | |
| R6 | Handoff between players | Phase 3 | done | |
| R7 | Device list aggregation | Phase 3 | done | Merged list in `RemoteService::devices` (pinned peers + hub registry + mDNS); shown on the Devices page |
| R8 | Controller UI in the app | 11 | done | Desktop Devices page: pairing code, pair by address+code, hub status, device list with live state, Control / Play there / Play on this device / Remove from hub / Forget; transport, queue and play actions follow the controlled device; "Controlling …" pill and output button in the player bar |
| R9 | Headless Linux player (`tonearmd`) | 11 | partial | Hub always, player with `--player`; static aarch64 hub build. `--player` checked on the desktop (2026-12-11, `hub-check handoff`): direct pairing, session 53 ms, playing 100 ms after the handoff, next applied. Not yet run on the board (needs a native build with ALSA) |
| R10 | Android: remote server in the playback service | 11 | not started | |
| R11 | Hub: registry, state cache, end-to-end relay (PROTOCOL.md §16) | 11 | done | `tonearm-remote::hub` + `relay`; three-instance localhost test (pair, register, relay control, state cache, offline, forget). Re-verified live on the Pi 2026-12-11 (session 85 ms, commands 4–49 ms). Fixed then: registry addresses were the bind address `0.0.0.0` (hub now uses the uplink's IP, §16.4a); new `hub.forget` to remove devices (and to leave); hub redeployed |
| R13 | Queue ownership and ordered remote commands | 11 | done | The queue belongs to the device that plays it. `RemoteControl` sends through one ordered outbox (pending absolute seeks/volume collapse, optimistic seek in the mirror, resync on failure); bindings split `local_*` (media session, audio focus, becoming noisy) from the controlled view; Android Controlling bar (Play here, Disconnect); chunked `queue.replace` when playing on a remote device. Tests: seek ±, next/previous, multi-thread bursts, controller's own queue untouched, local commands never reach the controlled device. Real-network reordering is fixed by construction, not reproduced live |
| R14 | Share servers between the owner's devices (PROTOCOL.md §17) | 11 | done | `sources.share` over the encrypted session (direct or relayed): Navidrome/Jellyfin settings + credential; receiver stores, syncs, then streams directly and resolves handed-over queues; no duplicates. Desktop and Android "Share my servers". Test with a fake Navidrome present on the phone only |
| R15 | Hub self-hosting | 11 | done | `tonearmd pair / devices / forget / status` over a private control socket (0600), pairing text with the address to enter, env configuration (`TONEARMD_*`), Docker image (`scratch`, UID 10001) + compose, CI job building and smoke-testing the image, `docs/self-hosting.md` (replaces pi-hub.md). Checked locally with the static x86-64 musl build; the Docker image itself is only built by CI (no Docker here) |
| R12 | Handoff between devices with different sources | 11 | done | Items carry ISRC and MusicBrainz IDs; a target without the item's source plays the same recording from its own library (ID, then title + artist + length ±3 s); test in `tonearm-app/tests/sources.rs` |

---

## Slice log

| Slice | Date | Result |
|---|---|---|
| Phase 3 | 2026-12-09 | `tonearm-remote`: 22 unit + 18 conformance tests, Android cross-build ok |
| 1 — Core model + database | 2026-12-09 | `tonearm-core` (8 tests), `tonearm-library` (1 unit + 18 integration tests). 20k-track ingest 3.3 s release / 10.3 s debug; search and album page ≈ 5 ms release |
| 2 — Local source + scanner | 2026-12-09 | `tonearm-testkit` (generated FLAC/WAV, FLAC verified bit-exact with FFmpeg), tag reader in `tonearm-library`, `tonearm-sources::local`; 9 sync tests. Manually checked against FFmpeg-encoded MP3, Opus, Vorbis, AAC, ALAC |

| 3 — Playback engine | 2026-12-10 | `tonearm-playback`: sample-exact gapless and crossfade (bit-exact capture tests), events released when audio is heard, real-time timing without underruns; checked on PipeWire (13.000 s for 8+8−3 s crossfade) |
| 4 — Queue + app facade | 2026-12-10 | `tonearm-app`: PlayQueue (shuffle restore, play next, repeat), Player over the engine with skip-on-error and history thresholds, queues saved (schema v2) and restored with position; 7 queue + 6 player tests |
| 5 — Linux desktop | 2026-12-10 | `tonearm-desktop` (Slint): browse, search, queue, transport; MPRIS (`tonearm-linux`, D-Bus test on a private bus); offscreen UI smoke test and PNG snapshots; started on KDE/Wayland |
| 11 — Remote + hub | 2026-12-10 | PROTOCOL.md §16 hub; relay with end-to-end Noise; `RemoteService` (pair, hub uplink, direct/relayed control, move playback); Devices page; `tonearmd` with a 3 MB static aarch64 build; protocol, app and UI tests |
| 4b — Playlists | 2026-12-10 | Schema v3 playlists, M3U/M3U8 import/export, save queue; library, app and UI tests |
| 6b — Android UI | 2026-12-10 | Compose UI rebuilt per `docs/android-ui.md` (P2.7–P2.12) and audio focus in the service (P2.6). Builds with `scripts/build-android.sh`; palette JVM test (4 tests) passes; lint clean on the app's code. Not installed: no phone attached during the session, so the device check and `docs/screenshots/` are pending |
| 9 — Audio processing | 2026-12-10 | `tonearm-dsp` (34 unit + 12 integration tests: analytic filter responses ±0.1 dB, bit-exact bypass, neutral stages ≤ 1 LSB at 24 bits, true-peak ceiling, click-free sweeps, gapless bypass toggle, speed/pitch duration and pitch); engine integration (6 tests: profile + ReplayGain, profile switch, 2× speed, skip silence, fade before skip, smart fades); app facade with per-output persistence across restarts (4 tests); FFI round trip; desktop Sound page (UI smoke test). CPU, ms per second of stereo audio at 44.1 / 48 / 96 / 192 kHz — desktop x86_64: preamp 0.05/0.06/0.10/0.20, EQ 10+10+2 5.43/5.94/11.82/23.65, dynamics 0.64/0.72/1.36/2.66, spatial 0.29/0.35/0.63/1.27, boost 0.05/0.05/0.10/0.24, limiter 4.10/4.62/8.91/17.85, whole chain 10.56/11.74/22.93/45.87, 31-band EQ 7.15/7.79/15.58/31.13, skip silence 0.04/0.04/0.08/0.17, 1.5× speed 1.44/1.67/6.04/23.07, +3 st pitch 3.01/3.43/11.73/43.06. Orange Pi 4A (aarch64 musl): preamp 0.62/0.68/1.36/2.71, EQ 28.90/31.46/62.93/125.91, dynamics 8.63/9.39/18.76/37.42, spatial 3.46/3.76/7.54/15.09, boost 0.80/0.87/1.75/3.49, limiter 24.84/27.05/54.17/108.47, whole chain 67.26/73.22/146.50/293.09 (7.3 % of one core at 48 kHz), 31-band EQ 38.05/41.34/82.66/165.66, skip silence 0.40/0.44/0.88/1.75, 1.5× speed 16.87/19.56/69.79/262.11, +3 st pitch 33.62/38.77/132.49/483.90 |
| 11b — Remote verified | 2026-12-11 | Live on the Pi hub and with `tonearmd --player`: pairing, registry, relayed and direct control, handoff. Fixed registry addresses (§16.4a), added `hub.forget` / Remove from hub, cross-source handoff (R12); hub redeployed to the Pi; new hub, resolver and UI tests |
| 5b — Desktop UI rebuild | 2026-12-11 | Slint UI rebuilt per `docs/desktop-ui.md` (DU.1–DU.6): tokens, sidebar/rail, Home, grids, detail headers, Now Playing, queue panel, Settings; art colour (OKLab); preferences persisted; offscreen snapshots light/dark/narrow/200 %; UI tests extended |

## Desktop UI rebuild (2026-12-11, `docs/desktop-ui.md`)

| ID | Item | Status | Notes |
|---|---|---|---|
| DU.1 | Design record and tokens | done | `docs/desktop-ui.md`; `ui/theme.slint` (warm neutrals, amber, OKLab art colour, type scale with text size 100–200 %, shape, spacing, motion with reduce-motion) |
| DU.2 | Shell | done | Sidebar (collapses to a rail below 980 px or on demand), player bar with the groove seek bar, queue side panel, full-window Now Playing with the turning record-label ring, toast status, keyboard shortcuts |
| DU.3 | Library screens | done | Home (jump back in, recently played/added, most played), album grid/list with sort, album / artist / playlist detail headers, artists grid with portraits, tracks, playlists |
| DU.4 | Device screens | done | Sources, Devices (incl. Remove from hub), Settings (scheme, text size, reduce motion), Sound re-skinned |
| DU.5 | Persistence and art colour | done | `desktop-ui.json` (scheme, reduce motion, text size, album order); accent from the cover with 4.5:1 contrast (unit-tested over all hues) |
| DU.6 | Checks | done | UI smoke + remote tests extended; `snapshot` renders 24 screens (light, dark, narrow, 200 % text); screenshots in `docs/screenshots/desktop/`. Windows build not tried (phase 4) |

| 11c — Remote ownership, sharing, hub release | 2026-12-11 | R13–R15; first-launch streaming fix (read-ahead + playback priority: first 512 KB behind 8 cover downloads at 400 KB/s 5.3 s → 1.9 s); desktop graphic EQ redesign; `play-check` diagnostics example |
| 12 — Playback fixes, fast stream start | 2026-12-11 | **Root causes and fixes.** (1) Android play snapping back to pause: not reproduced on the owner's phone (warm and cold starts, background media keys); two candidates fixed: a stale engine *Idle* note arriving after a new load stopped it and left the engine out of step with the player (later Play/Pause did nothing), and audio focus resumed playback the user had paused during a transient loss. Transition logging added (`tonearm.pb`). (2) Desktop position running ahead without sound: the position counted frames handed to the device, not heard ones; it now subtracts the device's buffer and latency (±50 ms test against an index-encoded file); cpal xruns no longer rebuild the stream (a 300 ms gap each); a watchdog reopens a device that consumes faster than real time. Not reproduced on the owner's desktop. (3) Distortion: WSOLA splice one sample off (−29 dB THD+N at 1.0028×, now −142 dB), speed/pitch stored a hair off neutral (snapped), EQ boosts clipping with the limiter off (peak guard), truncating integer conversion (rounded). (A) Streaming: progressive HTTP reader (one ranged request, reads return as bytes arrive), footer tags served from a prefetched tail, bounded seek probes on one keep-alive connection, per-source MP3 quality. (B) Seeking: seeks coalesced and applied in place on the open decoder, 5 ms fade and ring flush, seeks during a crossfade apply to the incoming track, MPRIS `Seeked` tested; stale start notes after quick skips dropped (engine and player). **First audio, before → after:** local FLAC 33 ms, WAV 12 ms (target 150 ms); fake LAN 4 MB/s FLAC 54 ms (target 1 s); owner's Navidrome on the LAN (3.0–3.6 MB/s) FLAC 448–469 → 299–320 ms, FLAC from 111 s 1003–1173 → 512–683 ms, MP3 transcode ≈ 270 ms (headers ≈ 250 ms); phone through Cloudflare (≈ 0.3 MB/s): original FLAC resume 2.2–5.0 s before the tail prefetch and 2.6 s after it, skips 1.9–3.7 s before and 3.3–3.5 s after (bandwidth-bound; on one 27 MB file the probe still read outside the 16 KB tail and the download restarted); MP3 192 first audio 0.41–1.54 s, resume 1.07–1.73 s. **Seek:** latency 6 ms local, 33 ms HTTP (targets 150/500 ms); 200 random seeks in 10 s local and over HTTP, then audio at the target within 50 ms. Opus transcoding is not offered (symphonia has no Opus decoder) |

## Known limitations (tracked)

| Area | Limitation | Plan |
|---|---|---|
| Tags | Explicit flag is not read from Vorbis comments (FLAC/Ogg): lofty's generic tag API drops unmapped keys such as `ITUNESADVISORY` | Read Vorbis comments through lofty's format-specific API for FLAC/Ogg |
| Tags | MP4 files tagged in QuickTime `mdta` layout (e.g. FFmpeg `-movflags use_metadata_tags`) show no tags | Low priority; music taggers write iTunes `ilst` atoms, which are read |
| Local sync | Changing tag options needs a full sync to apply to unchanged files | The settings UI will offer a full sync after such changes (slice 5) |
| Local sync | Identity is the absolute path; moving the library folder re-adds tracks and loses user data | Path-independent identity (content hash or relative path per root) before the Android slice |
| Playback | Android "play snaps back to pause" not reproduced; two candidate causes fixed (slice 12). Suspect left: a remote or media-key Play while the app has been in the background for more than ~10 minutes on Android 15+, where audio focus is refused and the app pauses (`[focus] request -> refused` in the log) | Owner: capture a log when it happens (Waiting on the owner) |
| Sources | Through Cloudflare the owner's Navidrome streams at ≈ 0.3 MB/s (≈ 3 MB/s on the LAN), so an original FLAC needs 2.6–3.5 s before first audio on the phone. Some files are still probed beyond the 16 KB tail, which restarts the download | MP3 192/320 per source (phone Settings → server) starts in 0.4–1.5 s; find which footer read misses the tail; desktop UI for the option still to do |
| Sources | Jellyfin transcoding (`/Audio/{id}/stream.mp3`) is tested against the fake server only; Opus is not offered (no decoder in symphonia) | Check against a real Jellyfin |
| Android | The AAudio stream is opened at app start and runs (silence) while idle: battery cost | Open/close the output with playback (engine output lifecycle) |
| Library | Ingest repeats album/artist lookups per track (≈160 µs/track release) | Batch-level cache when 100k-track budgets are measured |
