# Desktop UI (Linux and Windows)

The Slint interface of `tonearm-desktop`. This is its design record. The desktop version
carries the Android app's design language (`docs/android-ui.md`) over to a pointer-and-keyboard
window, so both clients read as one product.

## Sources

- `skills/ai-plugins/skills/slint`: the official Slint skill. It covers language and layout,
  gotchas, interop, icons and theming, and the polish checklist used in §8.
- `skills/slint-desktop-template`: the structure (`ui/theme.slint`, `ui/components/`,
  `ui/pages/`), a single `Theme` global, and hover states animated over 120–200 ms.
- `skills/slint-kit`: the conventions only. It is GPL-3.0 and tonearm is MPL-2.0, so the kit is
  **not a dependency**. From it we take:
  - one token global;
  - every interactive state designed in both schemes (hover, pressed, focus, disabled, selected);
  - checks at 200 % text;
  - stable keys in models;
  - virtualised lists.
- `skills/rust-skills`: Rust-side rules. Models are built off the UI thread, there are no
  `unwrap`s on user data, and borrowed slices are preferred to clones in hot paths.
- `docs/android-ui.md`: the direction, tokens and screen inventory this file adapts.

## 1. Direction

**Reading:** a personal music player at a desk. It is usually a second window next to work,
sometimes full screen in the evening. The listener browses by album, the music is local or on a
home server, and other devices in the house are controlled from here.

**Direction: "listening room"**, the same as Android.
- **Colour:** calm warm neutrals, paper-warm in light and warm near-black in dark. The only loud
  colour comes from the current album's art, or from brand amber when there is no art.
- **Type:** the system sans for everything you operate. A serif display face is used for one
  title per screen (album, artist, playlist, the Now Playing track). Numbers that tick use
  tabular figures.

**Signature moments (kept from Android):**
- **The groove.** The seek bar is a wavy line while music plays and a straight line when paused.
  The played part is in the art colour.
- **The breathing cover.** The Now Playing cover is a rounded square when paused. While playing
  it slowly rotates a scalloped "record label" ring behind it. Both stop under reduced motion.

**Desktop adaptations:**
- A **sidebar** replaces the bottom bar. It collapses to a 72 px rail below 900 px of window
  width, and the user can collapse it at any width.
- The **player bar** spans the bottom: art, title and artist on the left, transport and the
  groove in the centre, output and queue on the right.
- **Queue** is a right-hand panel beside the content, not a page, so you can browse while
  editing it.
- **Now Playing** is a full-window view that opens from the player bar's art. Its background is
  a gradient from the art colour.
- The native window frame is kept (§7).

## 2. Tokens (`ui/theme.slint`, global `Theme`)

- **Scheme:** follows the system (`Palette.color-scheme`), with an in-app override
  (system, light, dark).
- **Colour roles** (light / dark):

  | Role | Light | Dark |
  |---|---|---|
  | `surface` | `#FBF7F2` | `#16130F` |
  | `surface-low` | `#F5EFE7` | `#1E1A16` |
  | `surface-container` | `#EFE7DD` | `#26211C` |
  | `surface-high` | `#E8DFD3` | `#302A24` |
  | `surface-highest` | `#E0D5C7` | `#3B342D` |
  | `on-surface` | `#1F1A15` | `#EDE3D9` |
  | `on-surface-variant` | `#5E544A` | `#BFB2A4` |
  | `outline` | `#8F8377` | `#8A7E72` |
  | `primary` (amber) | `#8A4B12` | `#F2B677` |
  | `on-primary` | `#FFFFFF` | `#4A2800` |
  | `primary-container` | `#FFDCC0` | `#6B3A08` |
  | `error` | `#B3261E` | `#F2B8B5` |

  Every on-colour pair is at least 4.5:1.
- **Art colour:** Rust reduces the current cover to 32×32 and picks the most populous vivid hue.
  It then derives `art` (for accents) and `art-soft` (for the Now Playing gradient), with
  lightness clamped per scheme so text over them keeps 4.5:1. Without art they equal `primary`.
- **Type scale** (in `rem`, where 1 rem is the system default font size, so the user's size
  wins): `display` 2.25 serif 500; `headline` 1.5 serif 500; `title` 1.0 600; `body` 0.875;
  `label` 0.8125 600; `caption` 0.75; `eyebrow` 0.6875, uppercase, letter-spacing 0.06 rem.
- **Shape:** `xs 4`, `sm 8`, `md 12`, `lg 16`, `xl 28`, `full` (pill).
  - Albums are rounded squares (`md`).
  - Artists are circles with a scalloped ring on hover.
  - Playlists are rounded squares with a 4 px top-right corner.
- **Spacing:** a 4 px base: `xs 4, sm 8, md 12, lg 16, xl 24, xxl 32, hero 48`. Page gutters are
  32 px, or 16 px when the window is under 900 px.
- **Motion:** hover and pressed states take 150 ms ease-out. Panels and views move in 250 ms
  `ease-out-quart` and colour changes take 400 ms. Reduced motion (an in-app switch, defaulting
  to the system setting where Slint exposes it) sets every duration to 0 and flattens the groove.
- **Elevation:** none on cards. Shadows only for floating things (the player bar's top edge,
  popups, the Now Playing cover).

## 3. Screens

| Screen | Hero | Contents |
|---|---|---|
| Home | "Jump back in": the last played album, large | Recently played albums row, recently added albums row, most played tracks |
| Albums | — | A responsive cover grid (176 px tiles, 4–8 columns), or a list; sort by artist, title, year or recently added |
| Album | The cover plus a serif title | Artist, year, track count and length; Play, Shuffle, Add to queue; numbered track list |
| Artists | — | A grid of round portraits (the first album's cover) with names |
| Artist | A round portrait plus a serif name | Albums row, all tracks |
| Tracks | — | A virtualised list with number, title, artist, album and duration; Play all, Shuffle |
| Playlists | — | A list with import and export; each opens a detail |
| Search | The search field in the sidebar | Instant results (debounced 150 ms) grouped as artists, albums, tracks |
| Now Playing | The cover | Serif title, artist and album, the groove, the transport, shuffle and repeat, volume, an output chip, an "Up next" list |
| Queue (panel) | The current item | Reorder (drag handle, or up/down buttons and accessible actions), remove, jump, clear, save as playlist |
| Sources | — | Folders on this device; Navidrome and Jellyfin servers only (add, sync, remove) |
| Devices | — | This device and its pairing code; pair by address; the device list with Control, Play there, Remove from hub and Forget; hub status |
| Sound | The response curve | The existing DSP page, re-skinned with the tokens |
| Settings | — | Appearance (scheme, reduced motion), Sources, Devices, Sound, About |

**States on every screen:**
- **Loading:** skeleton tiles or rows in the final layout's shape.
- **Empty:** one sentence and one action, for example "Your library is empty. Add a folder or
  a Navidrome or Jellyfin server." with **Add music**.
- **Error:** what happened and what to do, with **Try again**.
- **Status messages:** a toast at the bottom right that fades after 4 s.

## 4. Navigation

```
Sidebar ─ Home | Albums | Artists | Tracks | Playlists
        ─ (This device) Sources | Devices | Sound | Settings
Content ─ list → detail (Album, Artist, Playlist) with a Back button and Alt+Left
Player bar ─ art → Now Playing (Esc closes) · queue button → Queue panel
```

Keyboard:
- Space plays and pauses.
- Ctrl+Left and Ctrl+Right skip.
- Ctrl+F focuses search.
- Esc closes Now Playing or the queue.

Every control is reachable with Tab and has a visible focus ring (2 px `primary`).

## 5. Accessibility

- Every icon button has `accessible-label`.
- Sliders expose a text value ("1:23 of 4:05", "Volume 75 %").
- State is never shown by colour alone: the online dot comes with the word, and the current
  queue row has an icon plus bold text.
- Targets are at least 32 px, or 40 px in the player bar.
- Text uses `rem`, and layouts are checked at 200 %.

## 6. Engineering rules

- `app.slint` keeps the public `AppWindow` API: property and callback names, which the Rust
  side and `tests/ui_*.rs` use. New features add properties; nothing existing is renamed.
- Components never read the core. All data comes in as properties and models, built in Rust off
  the UI thread (`background()`), with art loaded in batches.
- Colours, sizes and durations come only from `Theme` (enforced by review; the snapshot example
  renders both schemes).

## 7. Decisions where sources disagree

- **Frameless window (template) vs native frame.** The template draws its own title bar through
  `i-slint-backend-winit`, pinned to an exact Slint version, and calls `drag_window`. On GNOME
  Wayland this loses native snapping, shadows and the window menu, and the backend crate is not a
  stable API. **We keep the native frame.**
- **Std-widgets (Slint skill: prefer them for free focus and accessibility) vs a custom look.**
  Text inputs, scroll views, list views, combo boxes and sliders in forms stay std-widgets
  (Fluent style) for focus, IME and accessibility. Buttons, navigation items, tiles and the
  player controls are our own, because they carry the brand. Each one sets an accessible role,
  label and action, a focus ring and a pointer cursor, which is the skill's condition for
  hand-rolled controls.
- **Android's bottom navigation vs the desktop sidebar.** A sidebar, with the same destinations
  and order.

## 8. Checklist (every screen)

- [ ] Only `Theme` colours. Correct in light and dark (snapshot both).
- [ ] One spacing scale. Gutters of 32 or 16 px. No element touching the window edge.
- [ ] Long titles elide. Nothing clips at 900×600 or at 200 % text.
- [ ] Hover, pressed, focus and disabled states exist for every custom control, animated over
      150 ms.
- [ ] Loading, empty and error states exist.
- [ ] Icon buttons have labels. Sliders have text values.
- [ ] One serif title at most per screen.
- [ ] Under reduced motion nothing moves.

## 9. Critique pass (2026-12-11)

The `snapshot` example rendered 24 screens: every page in light and dark, a 820 px window
(the rail), and 200 % text. They were reviewed against §8 and the Slint skill's polish list.
Selected renders are in `docs/screenshots/desktop/`.

| Found | Fix |
|---|---|
| Elements without `x`/`y` are centred by Slint: the groove's played part sat mid-bar, and shelf tiles floated mid-row | Explicit `x: 0` / `y: 0` on positioned children (the skill's "only bind when overriding" note cuts both ways) |
| Generic `"serif"` is not resolved by the font back-end, so display titles fell back to sans | `Theme.serif` is set at start-up: `fc-match serif` on Linux, Georgia on Windows |
| Std-widgets (text fields, combo boxes, the Sound page) stayed light in the in-app dark scheme | `Palette.color-scheme` follows `Theme.scheme` (`sync-scheme()` in `AppWindow`) |
| Now Playing was translucent over the page | An opaque surface with the art wash on top |
| The detail Back button overlapped the cover | Its own row above the header, shown only when there is somewhere to go back to |
| Album column in track rows started at a different x on every row (stretch distributes from preferred widths) | `preferred-width: 0` on stretched columns |
| At 200 % text, rows overlapped and the player-bar times clipped | Row, nav and bar heights derive from the type scale (`Theme.row-height`, `nav-height`); time labels are sized in type units |
| Short pages (Devices) were vertically centred inside their scroll view | `alignment: start` on scrolled content |
| Binding loop: the window's minimum size depended on the sidebar width | The shell layout is positioned explicitly (`x`/`y`/size), as the compiler suggested |

**Open:**
- At 200 % text in an 800 px-high window, the sidebar's last item (Settings) is pushed below
  the fold. It is still reachable from the keyboard but is not visible. The sidebar should
  scroll.
- Icons do not scale with text size.
- Drag-to-reorder in the queue panel uses up/down buttons and accessible actions instead of a
  drag gesture.

## 10. Graphic equalizer (2026-12-11)

The first version put the band sliders in equal-width columns over a response curve drawn on a
logarithmic frequency axis. A band's control was not where its effect showed on the curve. There
were no dB values, no scale and no quick way back to flat.

The redesign (`ui/components/graphic-eq.slint`):

- **Position.** Each band sits at its real frequency on the curve's 20 Hz–20 kHz log axis (`x`
  from Rust), so the curve passes through the handles.
- **Scale.**
  - A dB grid at ±12, ±6 and 0, with labels; the 0 dB line is stronger.
  - Frequency labels along the axis with "Hz", shown every other label when crowded (31 bands),
    with the hovered band highlighted.
- **Values.** With 10 bands or fewer, every non-zero band shows its value. With more, the value
  shows on hover, drag or focus. A stem from 0 dB and the filled area under the curve show the
  boost or cut at a glance.
- **Input.**
  - Drag a band vertically in 0.5 dB steps, with a detent at 0 dB.
  - Mouse wheel: ±0.5 dB. Arrow keys: ±0.5 dB. Page Up / Page Down: ±3 dB.
  - Double-click or Home resets the band.
  - A handle keeps its value when released, and the model row updates in place.
- **Actions.** Band layout, presets and **Flat** (every band to 0 dB) are in the card header.
- **Off.** The curve dims and a note says the equalizer is off; edits still apply when it is
  turned on.
- **Accessibility.** Each band is a slider labelled with its frequency, with a spoken value
  ("plus 3 decibels") and increment and decrement actions.

Renders: `docs/screenshots/desktop/11-equalizer-{light,dark}.png`.
