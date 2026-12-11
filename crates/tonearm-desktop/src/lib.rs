//! Tonearm desktop app. The UI (ui/app.slint) is a thin view: this crate turns
//! library queries and player state from `tonearm-app` into Slint models, and
//! UI actions into `PlayerCommand`s. Library work runs on worker threads;
//! results are applied on the UI thread.
//!
//! [`set_inline_mode`] runs all of that synchronously instead, for offscreen
//! rendering (the `snapshot` example and UI smoke tests), where no event loop runs.

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tonearm_app::remote::{RemoteControl, RemoteService};
use tonearm_app::{
    AppCore, InsertAt, NamedPosition, Playback, PlayerCommand, PlayerState, QueueItem, Repeat,
};
use tonearm_core::model::{AlbumSort, LibraryFilter, Page, SortOrder, Track, TrackSort};
use tonearm_core::{AlbumId, ArtistId};
use tonearm_remote::DeviceId;

slint::include_modules!();

mod dsp;
mod palette;
mod prefs;

/// Formats milliseconds as `m:ss` or `h:mm:ss`.
fn fmt_ms(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(v)))
}

/// Shared between UI callbacks and worker threads.
struct State {
    core: Arc<AppCore>,
    remote: Option<Arc<RemoteService>>,
    /// The other device being controlled; `None` = this device.
    target: Mutex<Option<Arc<RemoteControl>>>,
    /// The track list currently shown (index → track for play/enqueue).
    tracks: Mutex<Vec<Track>>,
    scanning: AtomicBool,
    /// The item whose cover is shown in the now-playing bar.
    np_art_key: Mutex<String>,
    /// "Most played" on Home (index → track).
    top_tracks: Mutex<Vec<Track>>,
    /// Album order: 0 artist, 1 title, 2 year, 3 recently added.
    album_sort: std::sync::atomic::AtomicI32,
}

impl State {
    fn target(&self) -> Option<Arc<RemoteControl>> {
        self.target.lock().unwrap().clone().filter(|t| t.is_alive())
    }

    /// State, queue and position of the player the UI shows.
    fn view(&self, with_queue: bool) -> (PlayerState, Vec<QueueItem>, u64) {
        match self.target() {
            Some(t) => (
                t.state().unwrap_or_default(),
                if with_queue { t.queue() } else { Vec::new() },
                t.position_ms(),
            ),
            None => {
                let p = self.core.player();
                (
                    p.snapshot(),
                    if with_queue {
                        p.queue_items()
                    } else {
                        Vec::new()
                    },
                    p.position_ms(),
                )
            }
        }
    }
}

type Ui = slint::Weak<AppWindow>;

const ALL_TRACKS: &str = "All tracks";

static INLINE: AtomicBool = AtomicBool::new(false);

/// Runs background work inline and skips event-loop plumbing (offscreen rendering).
pub fn set_inline_mode() {
    INLINE.store(true, Ordering::SeqCst);
}

/// Runs `work` on a worker thread, then `apply` with its result on the UI thread.
fn background<T: Send + 'static>(
    ui: &Ui,
    work: impl FnOnce() -> T + Send + 'static,
    apply: impl FnOnce(AppWindow, T) + Send + 'static,
) {
    if INLINE.load(Ordering::SeqCst) {
        let r = work();
        if let Some(w) = ui.upgrade() {
            apply(w, r);
        }
        return;
    }
    let ui = ui.clone();
    std::thread::spawn(move || {
        let r = work();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = ui.upgrade() {
                apply(w, r);
            }
        });
    });
}

fn all_pages<T>(mut f: impl FnMut(Page) -> tonearm_library::Result<Vec<T>>) -> Vec<T> {
    let mut out = Vec::new();
    loop {
        let page = Page::new(out.len() as u32, Page::MAX_LIMIT);
        match f(page) {
            Ok(v) => {
                let n = v.len();
                out.extend(v);
                if n < Page::MAX_LIMIT as usize {
                    break;
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "library query failed");
                break;
            }
        }
    }
    out
}

fn track_rows(tracks: &[Track], numbered: bool) -> Vec<TrackRow> {
    tracks
        .iter()
        .enumerate()
        .map(|(i, t)| TrackRow {
            title: t.title.clone().into(),
            artist: t.artist_display.clone().into(),
            album: t.album_title.clone().unwrap_or_default().into(),
            duration: t.duration_ms.map(fmt_ms).unwrap_or_default().into(),
            number: if numbered {
                t.track_no.map(|n| n.to_string()).unwrap_or_default()
            } else {
                (i + 1).to_string()
            }
            .into(),
        })
        .collect()
}

fn show_tracks(st: &Arc<State>, w: &AppWindow, title: String, tracks: Vec<Track>, numbered: bool) {
    w.set_tracks(model(track_rows(&tracks, numbered)));
    w.set_tracks_all(title == ALL_TRACKS);
    w.set_tracks_title(title.into());
    *st.tracks.lock().unwrap() = tracks;
    if w.get_page() != 2 {
        w.set_back_page(w.get_page());
    }
    w.set_detail_kind(0);
    w.set_detail_subtitle(SharedString::default());
    w.set_detail_art(slint::Image::default());
    w.set_detail_albums(model(Vec::new()));
    w.set_page(2);
}

/// Detail header over the track list (album, artist or playlist).
fn show_detail(w: &AppWindow, kind: i32, subtitle: String, art: Option<PathBuf>) {
    w.set_detail_kind(kind);
    w.set_detail_subtitle(subtitle.into());
    w.set_detail_art(
        art.and_then(|p| slint::Image::load_from_path(&p).ok())
            .unwrap_or_default(),
    );
}

fn album_row(a: tonearm_core::model::Album) -> AlbumRow {
    AlbumRow {
        id: a.id.0 as i32,
        title: a.title.into(),
        artist: a.artist_display.into(),
        detail: format!(
            "{}{} tracks",
            a.year.map(|y| format!("{y} · ")).unwrap_or_default(),
            a.track_count
        )
        .into(),
        art: slint::Image::default(),
    }
}

fn album_sort(i: i32) -> (AlbumSort, SortOrder) {
    match i {
        1 => (AlbumSort::Title, SortOrder::Asc),
        2 => (AlbumSort::Year, SortOrder::Desc),
        3 => (AlbumSort::DateAdded, SortOrder::Desc),
        _ => (AlbumSort::Artist, SortOrder::Asc),
    }
}

/// Home: recently played and added albums, most played tracks.
fn load_home(st: &Arc<State>, ui: &Ui) {
    let core = st.core.clone();
    let core2 = st.core.clone();
    let st2 = st.clone();
    background(
        ui,
        move || {
            let lib = core.library();
            let played = lib.recently_played_albums(12).unwrap_or_default();
            let added = lib
                .albums(
                    &LibraryFilter::default(),
                    AlbumSort::DateAdded,
                    SortOrder::Desc,
                    Page::new(0, 16),
                )
                .unwrap_or_default();
            let top = lib.most_played_tracks(8).unwrap_or_default();
            (played, added, top)
        },
        move |w, (played, added, top)| {
            let played: Vec<AlbumRow> = played.into_iter().map(album_row).collect();
            let added: Vec<AlbumRow> = added.into_iter().map(album_row).collect();
            let ids: Vec<i64> = played
                .iter()
                .chain(added.iter())
                .map(|r| i64::from(r.id))
                .collect();
            w.set_recent_played(model(played));
            w.set_recent_added(model(added));
            w.set_top_tracks(model(track_rows(&top, false)));
            *st2.top_tracks.lock().unwrap() = top;
            load_album_art(&core2, &w.as_weak(), ids);
        },
    );
}

fn load_albums(st: &Arc<State>, ui: &Ui) {
    let core = st.core.clone();
    let core2 = st.core.clone();
    let sort = st.album_sort.load(Ordering::SeqCst);
    if let Some(w) = ui.upgrade() {
        w.set_album_sort(sort);
        w.set_loading(true);
    }
    background(
        ui,
        move || {
            let (by, order) = album_sort(sort);
            all_pages(|p| {
                core.library()
                    .albums(&LibraryFilter::default(), by, order, p)
            })
        },
        move |w, albums| {
            let rows: Vec<AlbumRow> = albums.into_iter().map(album_row).collect();
            let ids: Vec<i64> = rows.iter().map(|r| i64::from(r.id)).collect();
            w.set_albums(model(rows));
            w.set_loading(false);
            load_album_art(&core2, &w.as_weak(), ids);
        },
    );
}

/// Loads the now-playing cover when the current item changes.
fn refresh_np_art(st: &State, w: &AppWindow, uid: Option<String>) {
    let key = format!(
        "{}|{}",
        st.target().map(|t| t.name()).unwrap_or_default(),
        uid.clone().unwrap_or_default()
    );
    {
        let mut last = st.np_art_key.lock().unwrap();
        if *last == key {
            return;
        }
        *last = key;
    }
    if uid.is_none() {
        w.set_np_art(slint::Image::default());
        palette::apply(w, &slint::Image::default());
        return;
    }
    let core = st.core.clone();
    let target = st.target();
    let ui = w.as_weak();
    let fetch = move || match &target {
        Some(t) => t
            .state()
            .and_then(|s| s.current)
            .and_then(|c| core.media_art(&c.item.media, 256)),
        None => core.current_art(256),
    };
    let apply = |w: AppWindow, p: Option<PathBuf>| {
        let img = p
            .and_then(|p| slint::Image::load_from_path(&p).ok())
            .unwrap_or_default();
        palette::apply(&w, &img);
        w.set_np_art(img);
    };
    background(&ui, fetch, apply);
}

/// Fetches album covers in the background and fills them in, in batches.
fn load_album_art(core: &Arc<AppCore>, ui: &Ui, ids: Vec<i64>) {
    let core = core.clone();
    let ui = ui.clone();
    let inline = INLINE.load(Ordering::SeqCst);
    let job = move || {
        for chunk in ids.chunks(24) {
            let found: Vec<(i64, PathBuf)> = chunk
                .iter()
                .filter_map(|id| {
                    core.album_art(tonearm_core::AlbumId(*id), 320)
                        .map(|p| (*id, p))
                })
                .collect();
            if found.is_empty() {
                continue;
            }
            let ui = ui.clone();
            let apply = move || {
                let Some(w) = ui.upgrade() else { return };
                let images: Vec<(i64, slint::Image)> = found
                    .iter()
                    .filter_map(|(id, p)| slint::Image::load_from_path(p).ok().map(|i| (*id, i)))
                    .collect();
                for rows in [
                    w.get_albums(),
                    w.get_recent_played(),
                    w.get_recent_added(),
                    w.get_detail_albums(),
                ] {
                    for i in 0..rows.row_count() {
                        let Some(mut row) = rows.row_data(i) else {
                            continue;
                        };
                        if let Some((_, img)) =
                            images.iter().find(|(id, _)| *id == i64::from(row.id))
                        {
                            row.art = img.clone();
                            rows.set_row_data(i, row);
                        }
                    }
                }
            };
            if inline {
                apply();
            } else {
                let _ = slint::invoke_from_event_loop(apply);
            }
        }
    };
    if inline {
        job();
    } else {
        std::thread::spawn(job);
    }
}

fn load_artists(st: &Arc<State>, ui: &Ui) {
    let core = st.core.clone();
    let core2 = st.core.clone();
    background(
        ui,
        move || {
            all_pages(|p| {
                core.library()
                    .artists(&LibraryFilter::default(), SortOrder::Asc, p)
            })
        },
        move |w, artists| {
            let ids: Vec<i64> = artists.iter().map(|a| a.id.0).collect();
            let rows = artists
                .into_iter()
                .map(|a| ArtistRow {
                    id: a.id.0 as i32,
                    name: a.name.into(),
                    detail: match a.album_count {
                        1 => "1 album".to_owned(),
                        n => format!("{n} albums"),
                    }
                    .into(),
                    art: slint::Image::default(),
                })
                .collect();
            w.set_artists(model(rows));
            load_artist_art(&core2, &w.as_weak(), ids);
        },
    );
}

/// Artist portraits: the cover of each artist's first album.
fn load_artist_art(core: &Arc<AppCore>, ui: &Ui, ids: Vec<i64>) {
    let core = core.clone();
    let ui = ui.clone();
    let inline = INLINE.load(Ordering::SeqCst);
    let job = move || {
        for chunk in ids.chunks(24) {
            let found: Vec<(i64, PathBuf)> = chunk
                .iter()
                .filter_map(|id| {
                    let album = core
                        .library()
                        .artist_albums(ArtistId(*id))
                        .ok()?
                        .into_iter()
                        .next()?;
                    core.album_art(album.id, 320).map(|p| (*id, p))
                })
                .collect();
            if found.is_empty() {
                continue;
            }
            let ui = ui.clone();
            let apply = move || {
                let Some(w) = ui.upgrade() else { return };
                let rows = w.get_artists();
                for i in 0..rows.row_count() {
                    let Some(mut row) = rows.row_data(i) else {
                        continue;
                    };
                    if let Some((_, p)) = found.iter().find(|(id, _)| *id == i64::from(row.id))
                        && let Ok(img) = slint::Image::load_from_path(p)
                    {
                        row.art = img;
                        rows.set_row_data(i, row);
                    }
                }
            };
            if inline {
                apply();
            } else {
                let _ = slint::invoke_from_event_loop(apply);
            }
        }
    };
    if inline {
        job();
    } else {
        std::thread::spawn(job);
    }
}

fn refresh_sources(st: &State, w: &AppWindow) {
    use tonearm_core::model::ProviderKind;
    let rows: Vec<SourceRow> = st
        .core
        .sources()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.kind != ProviderKind::Local)
        .map(|p| {
            let filter = LibraryFilter {
                providers: vec![p.id],
                ..Default::default()
            };
            let count = st.core.library().track_count(&filter).unwrap_or(0);
            let state = st.core.library().sync_state(p.id).ok();
            let last = state
                .and_then(|s| s.last_result.map(|r| format!(" · last sync: {r}")))
                .unwrap_or_else(|| " · not synced yet".into());
            SourceRow {
                id: p.id.0 as i32,
                name: p.name.clone().into(),
                detail: format!("{} · {count} tracks{last}", p.kind).into(),
            }
        })
        .collect();
    w.set_sources(model(rows));
}

/// Builds a provider config from the add-source form.
fn source_config(
    kind_index: i32,
    url: &str,
    user: &str,
) -> Option<(tonearm_core::model::ProviderKind, serde_json::Value)> {
    use tonearm_core::model::ProviderKind;
    let server = |kind| {
        Some((
            kind,
            serde_json::json!({ "base_url": url, "username": user }),
        ))
    };
    // Must match `source-kinds` in ui/app.slint. Only Navidrome/Subsonic and
    // Jellyfin are offered (owner's scope, see CLAUDE.md); the other providers
    // stay in tonearm-sources, parked.
    match kind_index {
        0 => server(ProviderKind::Subsonic),
        1 => server(ProviderKind::Jellyfin),
        _ => None,
    }
}

fn load_playlists(st: &State, w: &AppWindow) {
    let rows: Vec<PlaylistRow> = st
        .core
        .library()
        .playlists()
        .unwrap_or_default()
        .into_iter()
        .map(|p| PlaylistRow {
            id: p.id as i32,
            name: p.name.into(),
            detail: format!("{} tracks · {}", p.entries, fmt_ms(p.duration_ms)).into(),
        })
        .collect();
    w.set_playlists(model(rows));
}

fn refresh_folders(st: &Arc<State>, w: &AppWindow) {
    let folders: Vec<SharedString> = st
        .core
        .music_folders()
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.display().to_string().into())
        .collect();
    w.set_folders(model(folders));
}

fn rescan(st: &Arc<State>, ui: &Ui, full: bool) {
    if st.scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    let core = st.core.clone();
    let st2 = st.clone();
    let ui2 = ui.clone();
    let progress_ui = ui.clone();
    background(
        ui,
        move || {
            let mut last = std::time::Instant::now();
            core.sync_all(full, &Default::default(), &mut |p| {
                if !INLINE.load(Ordering::SeqCst) && last.elapsed() > Duration::from_millis(200) {
                    last = std::time::Instant::now();
                    let text = format!("Syncing… {}/{} items", p.files_processed, p.files_found);
                    let ui = progress_ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui.upgrade() {
                            w.set_status(text.into());
                        }
                    });
                }
            })
        },
        move |w, results| {
            st2.scanning.store(false, Ordering::SeqCst);
            let mut parts = Vec::new();
            for (p, r) in results {
                parts.push(match r {
                    Ok(rep) => format!(
                        "{}: {} items, {} added, {} removed{}",
                        p.name,
                        rep.files_found,
                        rep.added,
                        rep.removed,
                        if rep.failed > 0 {
                            format!(", {} failed", rep.failed)
                        } else {
                            String::new()
                        }
                    ),
                    Err(e) => format!("{}: {e}", p.name),
                });
            }
            w.set_status(format!("Sync done. {}", parts.join("; ")).into());
            refresh_sources(&st2, &w);
            load_albums(&st2, &ui2);
            load_artists(&st2, &ui2);
        },
    );
}

/// Pushes player state (and optionally the queue) into the window.
fn apply_player(st: &State, w: &AppWindow, with_queue: bool) {
    let (s, queue, pos) = st.view(with_queue);
    let item = s.current.as_ref().map(|c| &c.item);
    w.set_np_title(
        item.map(|i| i.meta.title.clone())
            .unwrap_or_default()
            .into(),
    );
    w.set_np_artist(
        item.and_then(|i| i.meta.artist.clone())
            .unwrap_or_default()
            .into(),
    );
    w.set_np_album(
        item.and_then(|i| i.meta.album.clone())
            .unwrap_or_default()
            .into(),
    );
    w.set_playing(matches!(
        s.playback,
        Playback::Playing | Playback::Buffering
    ));
    let dur = item.and_then(|i| i.meta.duration_ms).unwrap_or(0);
    w.set_duration_ms(dur as f32);
    w.set_duration_text(fmt_ms(dur).into());
    w.set_volume(s.volume as f32);
    w.set_shuffle(s.shuffle);
    w.set_repeat(match s.repeat {
        Repeat::Off => 0,
        Repeat::All => 1,
        Repeat::One => 2,
    });
    w.set_position_ms(pos as f32);
    w.set_position_text(fmt_ms(pos).into());
    w.set_controlling(st.target().map(|t| t.name()).unwrap_or_default().into());
    refresh_np_art(st, w, item.map(|i| i.uid.clone()));
    if with_queue {
        let cur = s.current.as_ref().map(|c| c.index);
        let rows: Vec<QueueRow> = queue
            .into_iter()
            .enumerate()
            .map(|(i, q)| QueueRow {
                uid: q.uid.into(),
                title: q.meta.title.into(),
                artist: q.meta.artist.unwrap_or_default().into(),
                duration: q.meta.duration_ms.map(fmt_ms).unwrap_or_default().into(),
                current: Some(i) == cur,
                unavailable: q.meta.unavailable,
            })
            .collect();
        w.set_queue(model(rows));
    }
}

fn apply_position(st: &State, w: &AppWindow) {
    let pos = match st.target() {
        Some(t) => t.position_ms(),
        None => st.core.player().position_ms(),
    };
    w.set_position_ms(pos as f32);
    w.set_position_text(fmt_ms(pos).into());
}

/// Runs a player command on the device the UI controls. Remote commands go
/// through the controlled device's ordered outbox (never blocking the UI);
/// that device owns its queue, this one only asks.
fn command(st: &Arc<State>, w: &AppWindow, c: PlayerCommand) {
    match st.target() {
        None => {
            if let Err(e) = st.core.player().command(c) {
                w.set_status(e.message.into());
            }
        }
        Some(t) if INLINE.load(Ordering::SeqCst) => {
            if let Err(e) = t.command(c) {
                w.set_status(format!("Remote: {e}").into());
            }
        }
        Some(t) => {
            let ui = w.as_weak();
            t.send(
                c,
                Some(Box::new(move |r| {
                    if let Err(e) = r {
                        let msg = format!("Remote: {e}");
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = ui.upgrade() {
                                w.set_status(msg.into());
                            }
                        });
                    }
                })),
            );
            // Show the optimistic seek / volume at once.
            apply_position(st, w);
        }
    }
}

/// Plays `tracks` from `start` on the controlled device.
fn play_tracks(st: &Arc<State>, w: &AppWindow, tracks: &[Track], start: usize) {
    if st.target().is_none() {
        if let Err(e) = st.core.play_tracks(tracks, start) {
            w.set_status(e.to_string().into());
        }
        return;
    }
    let Some(t) = st.target() else { return };
    // Large lists go in chunks (PROTOCOL.md §9, queue.replace).
    match st.core.items_for(tracks) {
        Ok(items) => background(
            &w.as_weak(),
            move || t.load(items, start, 0, true),
            |w, r| {
                if let Err(e) = r {
                    w.set_status(format!("Remote: {e}").into());
                }
            },
        ),
        Err(e) => w.set_status(e.to_string().into()),
    }
}

fn enqueue(st: &Arc<State>, w: &AppWindow, tracks: &[Track], next: bool) {
    match st.core.items_for(tracks) {
        Ok(items) => command(
            st,
            w,
            PlayerCommand::QueueInsert {
                at: InsertAt::Named(if next {
                    NamedPosition::Next
                } else {
                    NamedPosition::End
                }),
                items,
                if_version: None,
            },
        ),
        Err(e) => w.set_status(e.to_string().into()),
    }
}

fn refresh_devices(st: &Arc<State>, ui: &Ui) {
    let Some(remote) = st.remote.clone() else {
        return;
    };
    background(
        ui,
        move || (remote.devices(), remote.hub_status(), remote.config().hub),
        |w, (devices, status, hub)| {
            let rows: Vec<DeviceRow> = devices
                .into_iter()
                .map(|d| {
                    let playing = d.state.as_ref().and_then(|s| {
                        s.current
                            .as_ref()
                            .map(|c| (s.playback, c.item.meta.title.clone()))
                    });
                    let detail = match playing {
                        Some((Playback::Playing, t)) => format!("Playing: {t}"),
                        Some((_, t)) => format!("Paused: {t}"),
                        None => d.addr.clone().unwrap_or_default(),
                    };
                    DeviceRow {
                        id: d
                            .id
                            .as_ref()
                            .map(|i| i.to_string())
                            .unwrap_or_default()
                            .into(),
                        name: d.name.into(),
                        detail: detail.into(),
                        online: d.online,
                        paired: d.paired,
                        hub: d.is_hub,
                        controllable: d.paired && !d.is_hub && d.id.is_some(),
                        in_hub: d.in_hub,
                    }
                })
                .collect();
            w.set_devices(model(rows));
            w.set_hub_status(
                match (hub, status) {
                    (None, _) => "not paired with a hub".to_owned(),
                    (Some(a), Some(tonearm_remote::hub::UplinkStatus::Online)) => {
                        format!("online ({a})")
                    }
                    (Some(a), Some(tonearm_remote::hub::UplinkStatus::Offline(e))) => {
                        format!("offline ({a}): {e}")
                    }
                    (Some(a), _) => format!("connecting to {a}…"),
                }
                .into(),
            );
        },
    );
}

/// Makes `t` the controlled device and follows its changes.
fn set_target(st: &Arc<State>, ui: &Ui, t: Option<Arc<RemoteControl>>) {
    *st.target.lock().unwrap() = t.clone();
    if let Some(w) = ui.upgrade() {
        apply_player(st, &w, true);
    }
    let Some(t) = t else { return };
    if INLINE.load(Ordering::SeqCst) {
        return;
    }
    let mut rx = t.subscribe();
    let (st, ui) = (st.clone(), ui.clone());
    std::thread::spawn(move || {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            let done = matches!(rx.blocking_recv(), Err(RecvError::Closed));
            let still = st
                .target
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|x| Arc::ptr_eq(x, &t));
            if !still {
                return;
            }
            let (st2, ui2) = (st.clone(), ui.clone());
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui2.upgrade() {
                    apply_player(&st2, &w, true);
                }
            });
            if done || !t.is_alive() {
                return;
            }
        }
    });
}

fn wire(st: &Arc<State>, w: &AppWindow) {
    let ui = w.as_weak();

    // `$st`/`$ui` are passed in so the closure bodies see the per-closure
    // clones (macro hygiene would otherwise hide them).
    macro_rules! on {
        ($st:ident, $ui:ident, $setter:ident, |$w:ident $(, $arg:ident)*| $body:expr) => {{
            let $st = $st.clone();
            let $ui = $ui.clone();
            w.$setter(move |$($arg),*| {
                let Some($w) = $ui.upgrade() else { return };
                #[allow(unused_variables)]
                let $st = &$st;
                #[allow(clippy::redundant_closure_call)]
                (|| $body)();
                if INLINE.load(Ordering::SeqCst) {
                    apply_player($st, &$w, true);
                }
            });
        }};
    }

    on!(st, ui, on_show_albums, |w| {
        w.set_page(0);
        load_albums(st, &ui);
    });
    on!(st, ui, on_show_artists, |w| {
        w.set_page(1);
        load_artists(st, &ui);
    });
    on!(st, ui, on_show_all_tracks, |w| {
        let core = st.core.clone();
        let st2 = st.clone();
        let _ = w;
        background(
            &ui,
            move || {
                all_pages(|p| {
                    core.library().tracks(
                        &LibraryFilter::default(),
                        TrackSort::Title,
                        SortOrder::Asc,
                        p,
                    )
                })
            },
            move |w, tracks| show_tracks(&st2, &w, ALL_TRACKS.into(), tracks, false),
        );
    });
    on!(st, ui, on_show_queue, |w| {
        apply_player(st, &w, true);
        w.set_queue_open(true);
    });
    on!(st, ui, on_show_home, |w| {
        w.set_page(8);
        load_home(st, &ui);
    });
    on!(st, ui, on_show_settings, |w| {
        w.set_page(9);
    });
    on!(st, ui, on_set_album_sort, |w, sort| {
        st.album_sort.store(sort, Ordering::SeqCst);
        save_prefs(st, &w);
        load_albums(st, &ui);
    });
    on!(st, ui, on_play_album, |w, id| {
        let core = st.core.clone();
        let st2 = st.clone();
        let _ = w;
        background(
            &ui,
            move || core.library().album(AlbumId(i64::from(id))),
            move |w, r| match r {
                Ok(d) => play_tracks(&st2, &w, &d.tracks, 0),
                Err(e) => w.set_status(e.to_string().into()),
            },
        );
    });
    on!(st, ui, on_play_top_track, |w, i| {
        let tracks = st.top_tracks.lock().unwrap().clone();
        play_tracks(st, &w, &tracks, i as usize);
    });
    on!(st, ui, on_queue_all, |w| {
        let tracks = st.tracks.lock().unwrap().clone();
        if !tracks.is_empty() {
            enqueue(st, &w, &tracks, false);
            w.set_status(format!("Added {} tracks to the queue", tracks.len()).into());
        }
    });
    on!(st, ui, on_appearance_changed, |w| {
        save_prefs(st, &w);
    });
    on!(st, ui, on_share_servers, |w, id| {
        let (Some(r), Some(id)) = (st.remote.clone(), DeviceId::parse(&id)) else {
            return;
        };
        let core = st.core.clone();
        w.set_status("Sharing your servers…".into());
        background(
            &ui,
            move || {
                let sources = core
                    .shareable_sources()
                    .map_err(|e| tonearm_app::remote::RemoteServiceError::Other(e.to_string()))?;
                r.share_sources(&id, &sources)
            },
            |w, res| match res {
                Ok(name) => w.set_status(format!("Shared your servers with {name}").into()),
                Err(e) => w.set_status(format!("Cannot share: {e}").into()),
            },
        );
    });
    on!(st, ui, on_remove_from_hub, |w, id| {
        let (Some(r), Some(id)) = (st.remote.clone(), DeviceId::parse(&id)) else {
            return;
        };
        let (st2, ui2) = (st.clone(), ui.clone());
        let _ = w;
        background(
            &ui,
            move || r.remove_from_hub(&id),
            move |w, res| {
                match res {
                    Ok(()) => w.set_status("Removed from the hub".into()),
                    Err(e) => w.set_status(format!("Cannot remove: {e}").into()),
                }
                refresh_devices(&st2, &ui2);
            },
        );
    });
    on!(st, ui, on_show_folders, |w| {
        refresh_folders(st, &w);
        refresh_sources(st, &w);
        w.set_page(4);
    });
    on!(st, ui, on_open_album, |w, id| {
        let core = st.core.clone();
        let st2 = st.clone();
        let _ = w;
        background(
            &ui,
            move || {
                let d = core.library().album(AlbumId(i64::from(id)))?;
                let art = core.album_art(d.album.id, 512);
                Ok::<_, tonearm_library::LibraryError>((d, art))
            },
            move |w, r| match r {
                Ok((d, art)) => {
                    let a = &d.album;
                    let total: u64 = d.tracks.iter().filter_map(|t| t.duration_ms).sum();
                    let subtitle = [
                        Some(a.artist_display.clone()),
                        a.year.map(|y| y.to_string()),
                        Some(match d.tracks.len() {
                            1 => "1 track".to_owned(),
                            n => format!("{n} tracks"),
                        }),
                        (total > 0).then(|| fmt_ms(total)),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                    let title = a.title.clone();
                    show_tracks(&st2, &w, title, d.tracks, true);
                    show_detail(&w, 1, subtitle, art);
                }
                Err(e) => w.set_status(e.to_string().into()),
            },
        );
    });
    on!(st, ui, on_open_artist, |w, id| {
        let core = st.core.clone();
        let st2 = st.clone();
        let name = w
            .get_artists()
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.name.to_string())
            .unwrap_or_default();
        let core2 = st.core.clone();
        background(
            &ui,
            move || {
                let artist = ArtistId(i64::from(id));
                let tracks = all_pages(|p| core.library().artist_tracks(artist, p));
                let albums = core.library().artist_albums(artist).unwrap_or_default();
                let art = albums.first().and_then(|a| core.album_art(a.id, 512));
                (tracks, albums, art)
            },
            move |w, (tracks, albums, art)| {
                let subtitle = format!(
                    "{} · {}",
                    match albums.len() {
                        1 => "1 album".to_owned(),
                        n => format!("{n} albums"),
                    },
                    match tracks.len() {
                        1 => "1 track".to_owned(),
                        n => format!("{n} tracks"),
                    }
                );
                let rows: Vec<AlbumRow> = albums.into_iter().map(album_row).collect();
                let ids: Vec<i64> = rows.iter().map(|r| i64::from(r.id)).collect();
                show_tracks(&st2, &w, name, tracks, false);
                show_detail(&w, 2, subtitle, art);
                w.set_detail_albums(model(rows));
                load_album_art(&core2, &w.as_weak(), ids);
            },
        );
    });
    on!(st, ui, on_search, |w, text| {
        let core = st.core.clone();
        let st2 = st.clone();
        let q = text.to_string();
        let _ = w;
        background(
            &ui,
            move || {
                core.library()
                    .search(&q, &LibraryFilter::default(), 200)
                    .map(|r| (q, r))
            },
            move |w, r| match r {
                Ok((q, res)) => show_tracks(&st2, &w, format!("Search: {q}"), res.tracks, false),
                Err(e) => w.set_status(e.to_string().into()),
            },
        );
    });
    on!(st, ui, on_play_track, |w, i| {
        let tracks = st.tracks.lock().unwrap().clone();
        play_tracks(st, &w, &tracks, i as usize);
    });
    on!(st, ui, on_play_all, |w, shuffle| {
        let tracks = st.tracks.lock().unwrap().clone();
        if tracks.is_empty() {
            return;
        }
        let start = if shuffle {
            (tonearm_remote::now_ms() as usize) % tracks.len()
        } else {
            0
        };
        if let Some(t) = st.target() {
            // One ordered sequence on the controlled device.
            match st.core.items_for(&tracks) {
                Ok(items) => background(
                    &ui,
                    move || {
                        t.command(PlayerCommand::SetShuffle(false))?;
                        t.load(items, start, 0, true)?;
                        if shuffle {
                            t.command(PlayerCommand::SetShuffle(true))?;
                        }
                        Ok::<_, tonearm_app::remote::RemoteServiceError>(())
                    },
                    |w, r| {
                        if let Err(e) = r {
                            w.set_status(format!("Remote: {e}").into());
                        }
                    },
                ),
                Err(e) => w.set_status(e.to_string().into()),
            }
            return;
        }
        command(st, &w, PlayerCommand::SetShuffle(false));
        play_tracks(st, &w, &tracks, start);
        if shuffle {
            command(st, &w, PlayerCommand::SetShuffle(true));
        }
    });
    on!(st, ui, on_queue_track, |w, i, next| {
        let t = st.tracks.lock().unwrap().get(i as usize).cloned();
        if let Some(t) = t {
            enqueue(st, &w, &[t], next);
        }
    });
    on!(st, ui, on_toggle, |w| command(
        st,
        &w,
        PlayerCommand::Toggle
    ));
    on!(st, ui, on_next, |w| command(st, &w, PlayerCommand::Next));
    on!(st, ui, on_previous, |w| command(
        st,
        &w,
        PlayerCommand::Previous
    ));
    on!(st, ui, on_seek, |w, v| command(
        st,
        &w,
        PlayerCommand::Seek {
            position_ms: Some(v.max(0.0) as u64),
            delta_ms: None
        }
    ));
    on!(st, ui, on_set_volume, |w, v| command(
        st,
        &w,
        PlayerCommand::SetVolume {
            volume: Some(f64::from(v)),
            delta: None
        }
    ));
    on!(st, ui, on_toggle_shuffle, |w| {
        let on = !st.view(false).0.shuffle;
        command(st, &w, PlayerCommand::SetShuffle(on));
    });
    on!(st, ui, on_cycle_repeat, |w| {
        let next = match st.view(false).0.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
        command(st, &w, PlayerCommand::SetRepeat(next));
    });
    on!(st, ui, on_queue_jump, |w, uid| command(
        st,
        &w,
        PlayerCommand::Jump { uid: uid.into() }
    ));
    on!(st, ui, on_queue_remove, |w, uid| command(
        st,
        &w,
        PlayerCommand::QueueRemove {
            uids: vec![uid.into()],
            if_version: None
        }
    ));
    on!(st, ui, on_queue_move, |w, uid, to| {
        if to >= 0 {
            command(
                st,
                &w,
                PlayerCommand::QueueMove {
                    uid: uid.into(),
                    to: to as usize,
                    if_version: None,
                },
            );
        }
    });
    on!(st, ui, on_queue_clear, |w| command(
        st,
        &w,
        PlayerCommand::QueueClear { if_version: None }
    ));
    on!(st, ui, on_add_folder, |w, path| {
        let path = PathBuf::from(path.trim());
        if path.as_os_str().is_empty() {
            return;
        }
        match st.core.add_music_folder(&path) {
            Ok(_) => {
                refresh_folders(st, &w);
                rescan(st, &ui, false);
            }
            Err(e) => w.set_status(e.to_string().into()),
        }
    });
    on!(st, ui, on_add_source, |w, kind, name, url, user, pass| {
        let Some((kind, config)) = source_config(kind, url.trim(), user.trim()) else {
            return;
        };
        let name = if name.trim().is_empty() {
            url.trim().to_owned()
        } else {
            name.trim().to_owned()
        };
        let pass = pass.to_string();
        let (core, st2, ui2) = (st.core.clone(), st.clone(), ui.clone());
        w.set_status(format!("Connecting to {name}…").into());
        background(
            &ui,
            move || {
                core.add_source(
                    kind,
                    &name,
                    config,
                    Some(&pass).filter(|p| !p.is_empty()).map(String::as_str),
                )
            },
            move |w, r| match r {
                Ok((_, about)) => {
                    w.set_status(format!("Added: {about}. Syncing…").into());
                    refresh_sources(&st2, &w);
                    rescan(&st2, &ui2, false);
                }
                Err(e) => w.set_status(format!("Cannot add the server: {e}").into()),
            },
        );
    });
    on!(st, ui, on_sync_source, |w, id, full| {
        let (core, st2, ui2) = (st.core.clone(), st.clone(), ui.clone());
        let id = tonearm_core::ProviderId(i64::from(id));
        w.set_status("Syncing…".into());
        background(
            &ui,
            move || core.sync_source(id, full, &Default::default(), &mut |_| {}),
            move |w, r| {
                match r {
                    Ok(rep) => w.set_status(format!("Sync done: {}", rep.summary()).into()),
                    Err(e) => w.set_status(format!("Sync failed: {e}").into()),
                }
                refresh_sources(&st2, &w);
                load_albums(&st2, &ui2);
                load_artists(&st2, &ui2);
            },
        );
    });
    on!(st, ui, on_remove_source, |w, id| {
        if let Err(e) = st
            .core
            .remove_source(tonearm_core::ProviderId(i64::from(id)))
        {
            w.set_status(e.to_string().into());
        }
        refresh_sources(st, &w);
        load_albums(st, &ui);
        load_artists(st, &ui);
    });
    on!(st, ui, on_show_playlists, |w| {
        w.set_page(6);
        load_playlists(st, &w);
    });
    on!(st, ui, on_open_playlist, |w, id| {
        let id = i64::from(id);
        let core = st.core.clone();
        let st2 = st.clone();
        let _ = w;
        background(
            &ui,
            move || {
                let p = core.library().playlist(id)?;
                let tracks: Vec<Track> = core
                    .library()
                    .playlist_entries(id)?
                    .into_iter()
                    .filter_map(|e| e.track)
                    .collect();
                Ok::<_, tonearm_library::LibraryError>((p, tracks))
            },
            move |w, r| match r {
                Ok((p, tracks)) => {
                    let missing = p.entries as usize - tracks.len();
                    let total: u64 = tracks.iter().filter_map(|t| t.duration_ms).sum();
                    let mut subtitle = format!("{} tracks · {}", tracks.len(), fmt_ms(total));
                    if missing > 0 {
                        subtitle.push_str(&format!(" · {missing} not in the library"));
                    }
                    let art = tracks
                        .iter()
                        .find_map(|t| t.album_id)
                        .and_then(|a| st2.core.album_art(a, 512));
                    show_tracks(&st2, &w, p.name, tracks, false);
                    show_detail(&w, 3, subtitle, art);
                }
                Err(e) => w.set_status(e.to_string().into()),
            },
        );
    });
    on!(st, ui, on_import_playlist, |w, path| {
        let path = PathBuf::from(path.trim());
        match st.core.import_m3u(&path) {
            Ok((_, matched)) => {
                w.set_status(
                    format!("Imported {} ({matched} tracks matched)", path.display()).into(),
                );
                load_playlists(st, &w);
            }
            Err(e) => w.set_status(format!("Import failed: {e}").into()),
        }
    });
    on!(st, ui, on_export_playlist, |w, id, target| {
        let target = PathBuf::from(target.trim());
        let id = i64::from(id);
        let file = match st.core.library().playlist(id) {
            Ok(p) if target.as_os_str().is_empty() || target.is_dir() => {
                let dir = if target.as_os_str().is_empty() {
                    st.core
                        .music_folders()
                        .ok()
                        .and_then(|f| f.into_iter().next())
                        .unwrap_or_default()
                } else {
                    target
                };
                dir.join(format!("{}.m3u8", p.name.replace('/', "_")))
            }
            Ok(_) => target,
            Err(e) => {
                w.set_status(e.to_string().into());
                return;
            }
        };
        match st.core.export_m3u(id, &file) {
            Ok(n) => w.set_status(format!("Exported {n} entries to {}", file.display()).into()),
            Err(e) => w.set_status(format!("Export failed: {e}").into()),
        }
    });
    on!(st, ui, on_delete_playlist, |w, id| {
        if let Err(e) = st.core.library().delete_playlist(i64::from(id)) {
            w.set_status(e.to_string().into());
        }
        load_playlists(st, &w);
    });
    on!(st, ui, on_save_queue_playlist, |w, name| {
        let name = if name.trim().is_empty() {
            "Queue".to_owned()
        } else {
            name.trim().to_owned()
        };
        match st.core.save_queue_as_playlist(&name) {
            Ok(_) => w.set_status(format!("Saved the queue as \"{name}\"").into()),
            Err(e) => w.set_status(e.to_string().into()),
        }
    });
    on!(st, ui, on_show_sound, |w| {
        w.set_page(7);
        match st.core.dsp_state() {
            Ok(s) => dsp::apply(st, &w, &s),
            Err(e) => w.set_status(e.to_string().into()),
        }
    });
    on!(st, ui, on_show_devices, |w| {
        w.set_page(5);
        refresh_devices(st, &ui);
    });
    on!(st, ui, on_allow_pairing, |w| {
        if let Some(r) = &st.remote {
            let code = r.open_pairing();
            let shown = format!(
                "{} {}",
                &code[..code.len().min(3)],
                &code[code.len().min(3)..]
            );
            w.set_pairing_code(shown.into());
        }
    });
    on!(st, ui, on_pair_device, |w, addr, code| {
        let Some(r) = st.remote.clone() else { return };
        let (addr, code) = (addr.trim().to_owned(), code.trim().to_owned());
        let st2 = st.clone();
        let ui2 = ui.clone();
        w.set_status(format!("Pairing with {addr}…").into());
        background(
            &ui,
            move || r.pair(&addr, &code),
            move |w, res| {
                match res {
                    Ok(d) => w.set_status(
                        format!(
                            "Paired with {}{}",
                            d.name,
                            if d.is_hub { " (hub)" } else { "" }
                        )
                        .into(),
                    ),
                    Err(e) => w.set_status(format!("Pairing failed: {e}").into()),
                }
                refresh_devices(&st2, &ui2);
            },
        );
    });
    on!(st, ui, on_control_device, |w, id| {
        let (Some(r), Some(id)) = (st.remote.clone(), DeviceId::parse(&id)) else {
            return;
        };
        let (st2, ui2) = (st.clone(), ui.clone());
        w.set_status("Connecting…".into());
        background(
            &ui,
            move || r.control(&id),
            move |w, res| match res {
                Ok(t) => {
                    w.set_status(format!("Controlling {}", t.name()).into());
                    set_target(&st2, &ui2, Some(t));
                }
                Err(e) => w.set_status(format!("Cannot connect: {e}").into()),
            },
        );
    });
    on!(st, ui, on_control_local, |w| {
        let _ = w;
        set_target(st, &ui, None);
    });
    on!(st, ui, on_forget_device, |w, id| {
        let _ = w;
        if let (Some(r), Some(id)) = (&st.remote, DeviceId::parse(&id)) {
            if st.target().is_some_and(|t| t.device_id() == id) {
                set_target(st, &ui, None);
            }
            r.forget(&id);
            refresh_devices(st, &ui);
        }
    });
    on!(st, ui, on_move_to, |w, id| {
        let (Some(r), Some(id)) = (st.remote.clone(), DeviceId::parse(&id)) else {
            return;
        };
        let (st2, ui2) = (st.clone(), ui.clone());
        w.set_status("Moving playback…".into());
        background(
            &ui,
            move || {
                let t = r.control(&id)?;
                r.play_there(&t)?;
                Ok::<_, tonearm_app::remote::RemoteServiceError>(t)
            },
            move |w, res| match res {
                Ok(t) => {
                    w.set_status(format!("Playing on {}", t.name()).into());
                    set_target(&st2, &ui2, Some(t));
                }
                Err(e) => w.set_status(format!("Cannot move playback: {e}").into()),
            },
        );
    });
    on!(st, ui, on_play_here, |w| {
        let (Some(r), Some(t)) = (st.remote.clone(), st.target()) else {
            return;
        };
        let (st2, ui2) = (st.clone(), ui.clone());
        background(
            &ui,
            move || r.play_here(&t),
            move |w, res| match res {
                Ok(()) => {
                    w.set_status("Playing on this device".into());
                    set_target(&st2, &ui2, None);
                }
                Err(e) => w.set_status(format!("Cannot move playback: {e}").into()),
            },
        );
    });
    on!(st, ui, on_rescan, |w, full| {
        let _ = w;
        rescan(st, &ui, full);
    });
}

/// The system's serif face for display titles.
fn serif_family() -> Option<String> {
    if cfg!(windows) {
        return Some("Georgia".into());
    }
    if cfg!(target_os = "macos") {
        return Some("New York".into());
    }
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", "serif"])
        .output()
        .ok()?;
    let name = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!name.is_empty()).then_some(name)
}

fn save_prefs(st: &State, w: &AppWindow) {
    let p = prefs::Prefs::from_window(w, st.album_sort.load(Ordering::SeqCst));
    if let Err(e) = p.save(st.core.data_dir()) {
        tracing::warn!(error = %e, "saving UI preferences failed");
    }
}

/// Forwards player events to the UI thread (coalesced).
fn watch_player(st: &Arc<State>, ui: &Ui) {
    let mut rx = tonearm_remote::backend::PlayerBackend::subscribe(st.core.player().as_ref());
    let st = st.clone();
    let ui = ui.clone();
    let pending = Arc::new(AtomicBool::new(false));
    let queue_dirty = Arc::new(AtomicBool::new(true));
    std::thread::Builder::new()
        .name("tonearm-ui-events".into())
        .spawn(move || {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                match rx.blocking_recv() {
                    Ok(tonearm_remote::backend::BackendEvent::Queue(_))
                    | Err(RecvError::Lagged(_)) => {
                        queue_dirty.store(true, Ordering::SeqCst);
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                }
                if pending.swap(true, Ordering::SeqCst) {
                    continue;
                }
                let (st, ui, pending, queue_dirty) =
                    (st.clone(), ui.clone(), pending.clone(), queue_dirty.clone());
                let _ = slint::invoke_from_event_loop(move || {
                    pending.store(false, Ordering::SeqCst);
                    if let Some(w) = ui.upgrade() {
                        apply_player(&st, &w, queue_dirty.swap(false, Ordering::SeqCst));
                    }
                });
            }
        })
        .expect("spawn UI event thread");
}

/// Servers shared by other devices: say so, then reload the library once
/// they have synced.
fn watch_app(st: &Arc<State>, ui: &Ui) {
    let mut rx = st.core.subscribe_events();
    let (st, ui) = (st.clone(), ui.clone());
    std::thread::spawn(move || {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            let ev = match rx.blocking_recv() {
                Ok(ev) => ev,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            };
            let (st, ui2) = (st.clone(), ui.clone());
            let _ = slint::invoke_from_event_loop(move || {
                let Some(w) = ui2.upgrade() else { return };
                match ev {
                    tonearm_app::AppEvent::SourceShared { name, from } => {
                        w.set_status(format!("{from} shared the server “{name}”; syncing…").into());
                        refresh_sources(&st, &w);
                    }
                    tonearm_app::AppEvent::SourceSynced { name, result } => {
                        match result {
                            Ok(summary) => w.set_status(format!("{name}: {summary}").into()),
                            Err(e) => w.set_status(format!("{name}: {e}").into()),
                        }
                        refresh_sources(&st, &w);
                        load_albums(&st, &ui2);
                        load_artists(&st, &ui2);
                        load_home(&st, &ui2);
                    }
                }
            });
        }
    });
}

/// Refreshes the device list when the remote service reports changes.
fn watch_remote(st: &Arc<State>, ui: &Ui, r: &RemoteService) {
    let mut rx = r.subscribe();
    let (st, ui) = (st.clone(), ui.clone());
    std::thread::spawn(move || {
        use tokio::sync::broadcast::error::RecvError;
        while !matches!(rx.blocking_recv(), Err(RecvError::Closed)) {
            let (st, ui2) = (st.clone(), ui.clone());
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui2.upgrade()
                    && w.get_page() == 5
                {
                    refresh_devices(&st, &ui2);
                }
            });
        }
    });
}

/// A running UI: the window plus the timer that keeps the position moving.
pub struct DesktopUi {
    pub window: AppWindow,
    _timer: slint::Timer,
}

impl std::fmt::Debug for DesktopUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopUi").finish_non_exhaustive()
    }
}

/// Builds the window over `core`: wires callbacks, loads the library and starts
/// following the player. `notice` is shown in the status line.
pub fn build(
    core: Arc<AppCore>,
    remote: Option<Arc<RemoteService>>,
    notice: Option<String>,
) -> Result<DesktopUi, slint::PlatformError> {
    let st = Arc::new(State {
        core: core.clone(),
        remote: remote.clone(),
        target: Mutex::new(None),
        tracks: Mutex::new(Vec::new()),
        scanning: AtomicBool::new(false),
        np_art_key: Mutex::new(String::new()),
        top_tracks: Mutex::new(Vec::new()),
        album_sort: std::sync::atomic::AtomicI32::new(prefs::load(core.data_dir()).album_sort),
    });
    let w = AppWindow::new()?;
    w.set_version(env!("CARGO_PKG_VERSION").into());
    if let Some(f) = serif_family() {
        w.global::<Theme>().set_serif(f.into());
    }
    prefs::load(core.data_dir()).apply(&w);
    wire(&st, &w);
    dsp::wire(&st, &w);
    let ui = w.as_weak();
    if let Some(r) = &remote {
        w.set_remote_enabled(true);
        w.set_my_name(r.name().into());
        w.set_my_id(r.device_id().to_string().into());
        if !INLINE.load(Ordering::SeqCst) {
            watch_remote(&st, &ui, r);
        }
    }
    if !INLINE.load(Ordering::SeqCst) {
        watch_player(&st, &ui);
        watch_app(&st, &ui);
    }
    apply_player(&st, &w, true);
    if let Some(msg) = notice {
        w.set_status(msg.into());
    }
    let has_servers = core
        .sources()
        .unwrap_or_default()
        .iter()
        .any(|p| p.kind != tonearm_core::model::ProviderKind::Local);
    if core.music_folders().unwrap_or_default().is_empty() && !has_servers {
        refresh_folders(&st, &w);
        refresh_sources(&st, &w);
        w.set_page(4);
    } else {
        w.set_page(8);
        load_home(&st, &ui);
        load_albums(&st, &ui);
        load_artists(&st, &ui);
        if !INLINE.load(Ordering::SeqCst) {
            // Pick up changes made while the app was closed.
            rescan(&st, &ui, false);
        }
    }
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(250),
        move || {
            if let Some(w) = ui.upgrade() {
                if INLINE.load(Ordering::SeqCst) {
                    apply_player(&st, &w, true);
                } else {
                    apply_position(&st, &w);
                }
            }
        },
    );
    Ok(DesktopUi {
        window: w,
        _timer: timer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_core::model::ProviderKind;

    #[test]
    fn every_offered_kind_has_a_config() {
        let kinds = [ProviderKind::Subsonic, ProviderKind::Jellyfin];
        for (i, k) in kinds.iter().enumerate() {
            assert_eq!(
                source_config(i as i32, "http://h", "u").map(|c| c.0),
                Some(*k),
                "index {i}"
            );
        }
        assert!(source_config(kinds.len() as i32, "x", "u").is_none());
        let slint = include_str!("../ui/app.slint");
        assert!(
            slint.contains(r#"source-kinds: ["Navidrome / Subsonic", "Jellyfin"]"#),
            "menu and mapping agree"
        );
    }
}
