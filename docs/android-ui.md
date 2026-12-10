# Android UI (phase 2)

The Android app's interface: Kotlin, Jetpack Compose and Material 3, over the Rust core through `tonearm-ffi`. This file is the design record. It was written before the rebuild and is updated as the work lands; the critique pass at the end records what was found and fixed.

Sources: the skills in `skills/` (read in this order: `README.md`, `mobile-design-skills/mobile-design-android`, `material-3-expressive`, `android-compose-design`, `android-design/android-design`, `android-design-skills/skills/**`, `android-agent-skills/skills/{compose-ui, material3, design-system, design-tokens, adaptive-ui, compose-animation, compose-navigation, accessibility, performance, permissions, notifications}`, `mobile-design`, `unslop-anything`, `designer-skills/{ui-design, interaction-design, visual-critique}`). The skills are guidance written by third parties; where they disagree, the decision is recorded in §8.

## 1. Read and direction

**Reading this as:** a personal music player for one listener with a home server, used one-handed in short sessions (commute, kitchen, desk), with an *Operate* interface whose one *Experience* moment is Now Playing, on Android 12–16 phones first and tablets/foldables second.

**Thesis per screen:** every screen has one job (browse, find, listen, tune) and one hero. Home's hero is "what you were listening to"; Now Playing's hero is the cover; the Sound screens' hero is the response curve.

**Direction: "listening room".** Calm, warm neutrals; the music supplies the colour. Surfaces are paper-warm in light and a warm near-black in dark. The only loud colour on a screen comes from the album art (Now Playing, album headers) or from the brand amber when there is no art. Type is the system sans for everything you operate, with a serif display face reserved for one title per screen (album, artist, playlist, Now Playing track). Numbers that tick (time, gains, frequencies) use tabular figures.

**Expression dial** (material-3-expressive "How much expression"): *everyday consumer, media* → expressive motion scheme, one or two expressive moments per screen, and *standard* treatment (no bounce) for the Sound and Settings screens, which are utilities.

**Signature (the one remembered thing):** the seek bar is a *groove*: a wavy line while music plays that flattens to a straight line when paused, with the played part in the art's colour. The cover's corners breathe with the transport: it springs from a rounded square (paused) to a 12-lobed "record label" scallop (playing). Both stop moving under "Remove animations"; the state is still announced in words.

## 2. Tokens

All values live in `android/app/src/main/java/dev/tonearm/app/ui/theme/`. Screens use roles, never raw values.

### Colour

- **Dynamic colour** on Android 12+ (`dynamicLight/DarkColorScheme`), on by default; a setting turns it off.
- **Branded fallback** (Android 8–11, or dynamic off): generated from the seed *amber* `#B5651D` with our own OKLab tonal palette (`Palette.roles(seed, dark)` in `ui/theme/Palette.kt`), tones chosen so every `on-*` pair is ≥ 4.5:1 (checked in a unit test).
- **Now-playing colours from the art:** the cover is reduced to 24×24, the most populous vivid hue is the seed, and a full `ColorScheme` is derived with the same tonal function. Now Playing, the mini player and album headers wrap their content in that scheme, so contrast rules hold by construction. Colour changes animate with an effects spring (no overshoot).
- **Surfaces carry hierarchy:** `surface` (page) → `surfaceContainerLow` (grouped content) → `surfaceContainer` (navigation, mini player) → `surfaceContainerHigh` (search field, chips, tiles) → `surfaceContainerHighest` (slider tracks). No dividers between rows; no shadows on cards. Elevation only for floating things (mini player, sheets, FAB).
- `primary` only for the main action on a screen, the selection, active sliders and the played part of the groove. `tertiary` for the single accent of the Sound screens (the EQ curve). `error` with an icon and text, never colour alone.

### Type

Material 3's 15 roles on the system sans (Roboto / the OEM font), with these changes:

| Role | Change | Used for |
|---|---|---|
| `displaySmall` / `headlineMedium` | `FontFamily.Serif`, weight 500 | the one display title per screen |
| `titleLarge`/`titleMedium` | weight 600 | section titles, list headlines |
| `labelLarge`/`labelMedium` | weight 600 | buttons, chips |
| `numeric` (extended) | `tnum` feature, `labelLarge` metrics | times, dB, Hz, counts |
| `eyebrow` (extended) | `labelSmall`, uppercase, +0.8 sp tracking | group headers ("RECENTLY ADDED") |

No bundled fonts: the APK stays small and the user's system font and font size win. Text is in `sp` and must hold at 200 %.

### Shape

| Token | Radius | Used for |
|---|---|---|
| `xs` | 4 dp | inner corners of grouped rows |
| `sm` | 8 dp | small covers in rows |
| `md` | 12 dp | covers in grids, text fields |
| `lg` | 16 dp | cards, grouped list outer corners |
| `xl` | 28 dp | sheets, the Now Playing cover (paused), dialogs |
| `full` | pill | buttons, chips, search field, nav indicator |
| `scallop(n, depth)` | polar shape | artists (8 lobes), the playing cover (12 lobes), the loading indicator (morphs 6 ↔ 9 lobes) |

One shape per kind of thing: albums are rounded squares, artists are 8-lobed scallops, playlists are rounded squares with an `xs` top-right corner ("a page"), genres are pills.

### Spacing

4-dp base: `xs 4, sm 8, md 12, lg 16, xl 24, xxl 32, hero 48`. Screen gutters 16 dp (compact) / 24 dp (medium and up). Rows: one line 56 dp, two lines with a cover 72 dp, per list one height.

### Motion

Expressive springs (damping 0.8, stiffness 380) for browsing and Now Playing, standard springs (0.9, 700) for Sound and Settings, from our own `MotionTokens` (`ui/theme/Theme.kt`): material3 1.4's `MotionScheme` is internal (§8). Spatial springs move, resize and morph; effects springs change colour and opacity. Speed follows size: fast for controls, default for sheets and panes, slow for the full-screen player. Under "Remove animations" (`ANIMATOR_DURATION_SCALE == 0`) every spatial animation snaps, the groove is flat, the cover does not breathe, and colour changes cross-fade.

### Haptics

`CLOCK_TICK` on each slider detent (EQ bands at 0 dB and every 1 dB, speed at 1.0×, balance at centre), `CONFIRM` when a profile is saved or an import succeeds, `REJECT` on failure, `LONG_PRESS` when a queue row is picked up. Not on ordinary taps.

## 3. Screen inventory

Every screen has loading, empty, error-with-retry and offline states (§5), a `@Preview` in light, dark, 200 % font and compact width, and a stateless composable fed by a state holder.

| Screen | Pattern | Hero | Notes |
|---|---|---|---|
| Home | Hub | "Jump back in" (last played album, large) | Recently added albums carousel, most played tracks, servers needing attention |
| Library | Tab list | — | Albums / Artists / Tracks / Genres / Playlists as a scrollable tab row; sort menu; grid ↔ list for albums; fast scrolling via paged loading |
| Album | Detail | cover + serif title | Play, shuffle, add to queue; track list with numbers; colours from the cover |
| Artist | Detail | scallop portrait (first album cover) + serif name | Albums row, all tracks |
| Playlist | Detail | 2×2 cover mosaic | Tracks; play / shuffle |
| Genre | Detail | name in a pill | Tracks |
| Search | Tab list | the search field | Instant (debounced 150 ms) results grouped as artists, albums, tracks; recent searches when empty |
| Now Playing | Experience | cover | Shared-element expansion from the mini player; drag down on the cover to dismiss (button alternative); groove seek bar with buffering state; transport; shuffle and repeat; output chip (route name, opens Sound); queue sheet; sleep timer sheet |
| Queue (sheet) | List | current item | Drag handle to reorder (and "Move up/down" accessibility actions), swipe to remove (and a "Remove" action), tap to jump |
| Sleep timer (sheet) | Choice | — | 15 / 30 / 45 / 60 min, end of track, off; fades out through the engine's transport fade |
| Sound (hub) | Settings | response curve of the active profile | Output and profile picker, bypass switches, entries to each editor with a one-line summary |
| Graphic EQ | Tool | curve with draggable band handles | Layout 5/10/15/31, presets, reset; handles snap with a tick at 0 dB; TalkBack: each band is an adjustable slider "125 hertz, plus 3 decibels" |
| Parametric EQ | Tool | curve with filter dots | List of filters with type, frequency, gain, Q; add/remove; AutoEQ import (file picker) with a report |
| Dynamics | Settings | — | Compressor, expander, gate, limiter |
| Spatial | Settings | — | Crossfeed (presets), virtualizer, width, mono, balance, volume boost |
| ReplayGain | Settings | — | Mode, reference, preamp, fallback, clipping protection |
| Speed & pitch | Tool | the speed value (large, tabular) | Speed 0.5–3.0×, pitch ±12 st, reset; skip silence; transitions |
| Servers | Settings | — | Navidrome and Jellyfin only; add (form), sync, remove; phone music with permission rationale |
| Devices | Settings | — | This device, pairing code, pair by address, device list, control / play there |
| Settings | Settings | — | Appearance (theme, dynamic colour), Sound, Servers, Devices, Playback (transitions, audio focus), About |

## 4. Navigation map

```
Root (bar on compact width or compact height, rail otherwise)
├── Home ─────────────┐
├── Library ──────────┤── Album(id) ── Artist(id)
│                     ├── Artist(id) ── Album(id)
│                     ├── Playlist(id)
│                     └── Genre(id)
├── Search ───────────┘
└── Settings ── Sound ── GraphicEq | ParametricEq | Dynamics | Spatial | ReplayGain | SpeedPitch
            ├── Servers ── AddServer (sheet)
            └── Devices
Mini player (above the bar, every root screen) ⇄ Now Playing (full screen)
                                                  ├── Queue (sheet)
                                                  ├── Sleep timer (sheet)
                                                  └── Output chip → Sound
```

- Each top-level destination keeps its own back stack; reselecting the active destination pops to its root.
- Back is predictive everywhere: detail screens follow the system preview; Now Playing scales and slides with the gesture and collapses into the mini player; sheets follow their own drag.
- **List and detail** on expanded widths (≥ 840 dp): Library shows the list (≤ 420 dp) beside the open album/artist/playlist; Settings shows its list beside the open page. Medium widths keep one pane with the rail.
- The start destination is Home; with an empty library it shows the "Add a server" empty state that leads to Servers.

## 5. States

| State | Look | Copy pattern |
|---|---|---|
| Loading | Skeleton rows/tiles in the final layout's shape; the morphing scallop indicator only for waits without a layout (sync) | — |
| Empty | Centred, a scallop seat with an icon, one sentence and one action | "Your library is empty. Add a Navidrome or Jellyfin server to start." → **Add a server** |
| Error | Same seat in `errorContainer`, what happened and what to do, **Try again** | "Couldn't load albums. Check the server is on, then try again." |
| Offline | Cached content stays; a slim banner on `surfaceContainerHigh` with a cloud-off icon | "You're offline. Showing music already on this phone." |
| Success | Snackbar, past tense, one action | "Profile saved" / "Imported 9 filters" |

## 6. Accessibility

- Targets ≥ 48 dp everywhere (icon buttons use the default 48 dp minimum; small visuals keep a 48 dp touch area).
- TalkBack: rows merge their text (`mergeDescendants`), headings are marked, the mini player announces "Now playing: title by artist", the groove is an adjustable slider with time in words ("1 minute 20 seconds of 3 minutes 45"), sliders announce value and unit, every swipe and drag has a custom action (remove, move up, move down), state is spoken not only shown (repeat one, shuffle on, bypassed).
- 200 % font: rows grow (no fixed heights on text), titles wrap to two lines, the transport stays on screen (Now Playing scrolls if needed).
- Contrast: ≥ 4.5:1 for text and ≥ 3:1 for icons in both themes, including art-derived schemes (generated tones are checked).
- Reduced motion: §2 Motion.
- RTL: directional icons (back, next) mirror; media transport icons do not.

## 7. Engineering rules

- One `UiState` per screen (`Loading | Content | Empty | Error`), produced by a state holder that calls the core on `Dispatchers.IO`; composables are stateless and previewable.
- Player state is one `StateFlow<PlayerUi>` fed by the core's listener plus a 500 ms position tick only while Now Playing or the mini player is visible.
- Lists: `LazyColumn`/`LazyVerticalGrid` with stable keys (`id`/`uid`) and `contentType`; `animateItem` for queue changes; covers load per item through `ArtCache` (LRU, decoded at the displayed size).
- No new dependencies beyond the Compose BOM, activity, lifecycle and Media3 already used (§8).
- Edge-to-edge (`enableEdgeToEdge`), insets from `Scaffold` and `WindowInsets`; nothing under system bars.
- The playback service owns audio focus and becoming-noisy (P2.6): it pauses on permanent loss and on headphone unplug, pauses and resumes on transient loss, and ducks (volume × 0.2) on "may duck".
- Output routing: the app reports the active route (`speaker`, `wired:<name>`, `bt:<address>`, `usb:<name>`) to the core with `setDspOutput`, so each output keeps its own Sound profile.

## 8. Decisions where the skills disagree

| Topic | Options | Decision | Why |
|---|---|---|---|
| Material version | mobile-design-android: use the alpha track for Expressive components; material-3-expressive: don't upgrade dependencies as a side effect, fall back to the standard components with the shape and motion rules | **Stay on BOM 2025.09.01 (material3 1.4.0).** Its AAR contains `MaterialExpressiveTheme`, `MotionScheme`, `ShortNavigationBar` and `WideNavigationRail`, but the first build showed they are *internal* in the stable 1.4.0, and `MaterialShapes`, `ButtonGroup`, `LoadingIndicator`, wavy progress and the floating toolbar are absent. So: `MaterialTheme` with our own spring `MotionTokens` (the Expressive values), the stable `NavigationBar`/`NavigationRail`, polar scallop shapes, a morphing scallop loading indicator and the groove seek bar | A 1.5 alpha would change under us; the missing pieces are small, and the signature (groove) would be custom anyway |
| `graphics-shapes` | material-3-expressive uses `RoundedPolygon`/`Morph` | **Not added.** Scallops are a polar function `r(θ) = R·(1 + d·cos(nθ))`, and morphs interpolate `n` and `d` | Covers our three shapes with ~40 lines and no dependency |
| Icons | material-icons-extended (≈ 7 MB of sources, slow builds) vs Material Symbols vs a custom set | **A small custom set** (`ui/theme/Icons.kt`): 2 dp round-capped strokes on a 24 dp grid, drawn as `ImageVector`s | mobile-design and unslop: "one icon family"; the set is part of the identity and adds no dependency |
| Navigation library | compose-navigation: type-safe Navigation Compose; adaptive-ui: `NavigationSuiteScaffold`, `ListDetailPaneScaffold` | **Own typed back stack** (`sealed interface Route`, one stack per tab; the activity handles configuration changes itself, so stacks survive rotation and theme changes but not process death) with `PredictiveBackHandler`, plus our own bar/rail switch and two-pane layout | Fewer dependencies; the app has ~20 routes; predictive back and list-detail are still honoured |
| Permissions | android-agent-skills: Accompanist Permissions | **Activity Result API** with an in-context rationale card | Accompanist permissions is experimental and adds a dependency; the platform API is enough |
| Atmosphere | android-compose-design: gradients, blur, grain, glows; material-3-expressive and unslop: no frosted glass, glows or blur as surfaces | **Tonal surfaces only**, plus one art-coloured vertical wash behind the Now Playing cover | The art is the atmosphere; decoration that solves no problem is slop |
| Bottom bar indicator | android-compose-design: restyle the stock pill; material-3-expressive: pill indicator is the M3E pattern | **Keep the M3E pill**, in `secondaryContainer`, with our icons and bold active label | Platform familiarity; identity lives in icons, type and the player |
| Display face | material-3-expressive: Fraunces; android-compose-design: a distinctive bundled font | **System serif** for one title per screen, no bundled font | No font download; respects the user's system font scale and keeps the APK small |
| Screenshot tests | android-design: `@PreviewTest`; brief: screenshot tests *or* adb screenshots | **adb screenshots** in `docs/screenshots/` from the owner's phone, plus previews (`ui/Previews.kt`, `@ScreenPreviews` = light, dark, 200 % font, 320 dp) | No new test plugin. Added only `ui-tooling-preview` (and `ui-tooling` for debug builds) for `@Preview`, and JUnit for the palette's JVM test |
| Baseline profiles | performance skill: add them | **Not now** | They need a macrobenchmark module and a device run; recorded as a follow-up |

## 9. Rules checklist (used for every screen)

- [ ] One job and one hero; at most one filled button.
- [ ] Colours from roles (or the art scheme), radii from the shape scale, spacing from the scale; no hex in screens.
- [ ] Light and dark; dynamic colour with an extreme wallpaper; art schemes keep 4.5:1.
- [ ] Bar on compact, rail on medium and up; list-detail on expanded where §4 says so.
- [ ] Edge-to-edge; nothing under system bars; lists have bottom content padding for the mini player.
- [ ] Predictive back pops one step; reselecting a tab pops to its root.
- [ ] Loading, empty, error (with retry) and offline states.
- [ ] Targets ≥ 48 dp; TalkBack names, roles, states, headings, custom actions for gestures.
- [ ] 200 % font: no clipping, main action reachable.
- [ ] Springs from the motion scheme; spatial for movement, effects for colour; nothing moves under "Remove animations".
- [ ] Haptics only on detents and outcomes.
- [ ] Copy: sentence case, second person, verbs on buttons, real units (dB, Hz, ×, min).
- [ ] Stable keys and `contentType` in lazy lists; no work in composition.
- [ ] `@Preview`: light, dark, 200 % font, compact width.

## 10. Critique pass

Done on the code after the rebuild (2026-12-10), against §9 and the unslop and visual-critique skills. The phone was not connected, so this pass is on code, previews and lint, not on rendered pixels; the device pass is still open (below).

**Found and fixed**

| Finding | Fix |
|---|---|
| Home's title "Listening room" was the design direction's name leaking into the UI: cute, not useful | Title is "Home" |
| Sound curve used `primary`, the same colour as every selected control, so the curve was not the screen's hero | Curve and handles use `tertiary`, the Sound screens' one accent |
| Now Playing was a flat surface; §8 promised one art-coloured wash | `primaryContainer` (from the art scheme) fades into `surface` over the top two thirds |
| Graphic EQ drag compared against the gains of the first composition (stale closure), so dragging a band back to its starting value was ignored | Gesture handlers use `rememberUpdatedState`; the comparison reads the model's current config |
| Queue drag computed the source index from a stale queue | Same fix |
| "Sync now" and "Connect and sync" stayed busy forever after a failure | `Actions.fetch` takes a failure callback; both reset |
| Bluetooth route key used `AudioDeviceInfo.address` (API 28) on minSdk 26 | Address only on 28+, product name otherwise |
| Phone-music scan named `IS_AUDIOBOOK` (API 29) in its query, which fails on Android 8–9 | Music-only selection before Android 10 |
| `getMainExecutor` (API 28) and an un-opted Media3 unstable API in `MainActivity` (lint errors) | `ContextCompat.getMainExecutor`; `@OptIn(UnstableApi)` |
| Material3 1.4's Expressive theme and motion scheme are internal | Own motion tokens; stable bar and rail (§8) |

**Checked and holding**

- Contrast: the palette test checks ten text/background pairs at 36 hues × 3 chromas × light/dark; all ≥ 4.5:1.
- One filled button per screen (Play on detail pages, Play in Home's hero, the main action in sheets).
- Targets: icon buttons and chips are ≥ 48 dp; the queue drag handle is 56 dp.
- TalkBack: headings on titles; the groove seek bar and every Sound slider are adjustable with spoken values ("plus 3.0 decibels", "2 minutes 1 second of 5 minutes 37 seconds"); queue rows have Move up / Move down / Remove actions; the mini player reads as one "Now playing" node with separate buttons; error states are polite live regions.
- Reduced motion: spatial springs snap, the groove is flat, the cover does not breathe, the loading scallop stands still.
- Lint on the app's own code: no errors. The remaining lint errors are in the UniFFI-generated bindings (`java.lang.ref.Cleaner` API 33, `reachabilityFence` API 28); see the follow-ups.

**Still open**

- Device pass: install on the owner's phone, take `docs/screenshots/` (Home, Library, Album, Search, Now Playing, Queue, Sound hub, Graphic EQ, Servers, Devices, Settings; light and dark; 200 % font), and look at the art scheme on real covers.
- `contentType` on mixed lazy lists; playlist covers with the `xs` "page" corner; the mini player in the art scheme; `CONFIRM`/`REJECT` haptics on profile save and import outcomes.
- The player polls twice a second while the app is in the foreground, not only while the player is visible.
- Baseline profiles (§8).
- Generated bindings on Android 8–8.1: `reachabilityFence` needs API 28; either raise minSdk to 28 or ask UniFFI for a fallback.
