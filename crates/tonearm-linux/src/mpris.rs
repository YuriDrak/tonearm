//! MPRIS 2 (`org.mpris.MediaPlayer2` + `.Player`) for the player service.
//!
//! The D-Bus side runs on its own thread with a small tokio runtime. Calls map
//! one-to-one onto `PlayerCommand`s; player events become `PropertiesChanged`
//! signals, and position jumps become `Seeked`.

use mpris_server::zbus::{Result as ZResult, fdo};
use mpris_server::{
    LoopStatus, Metadata, PlaybackRate, PlaybackStatus, PlayerInterface, Property, RootInterface,
    Server, Signal, Time, TrackId, Volume,
};
use std::sync::Arc;
use tokio::sync::{broadcast, oneshot};
use tonearm_app::{Playback, Player, PlayerCommand, PlayerState, Repeat};
use tonearm_remote::backend::{BackendEvent, PlayerBackend};

/// Called for `Raise` (bring the window to the front) and `Quit`.
pub type Hook = Arc<dyn Fn() + Send + Sync>;

/// Options for [`start`].
#[derive(Clone, Default)]
pub struct Options {
    /// Bus name suffix: `org.mpris.MediaPlayer2.<bus_name>`.
    pub bus_name: String,
    /// Shown by desktop widgets.
    pub identity: String,
    /// `.desktop` file name without the extension.
    pub desktop_entry: String,
    pub raise: Option<Hook>,
    pub quit: Option<Hook>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("bus_name", &self.bus_name)
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

/// Keeps the MPRIS service alive; dropping it unregisters the bus name.
#[derive(Debug)]
pub struct Handle {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Adapter {
    player: Arc<Player>,
    opts: Options,
}

fn fail(e: tonearm_remote::wire::ErrorBody) -> fdo::Error {
    fdo::Error::Failed(e.message)
}

impl Adapter {
    fn cmd(&self, c: PlayerCommand) -> fdo::Result<()> {
        self.player.command(c).map(|_| ()).map_err(fail)
    }
}

/// D-Bus object path for a queue item uid (only `[A-Za-z0-9_]` allowed).
fn track_id(uid: &str) -> TrackId {
    let safe: String = uid
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    TrackId::try_from(format!("/org/tonearm/track/t{safe}")).unwrap_or(TrackId::NO_TRACK)
}

fn status(p: Playback) -> PlaybackStatus {
    match p {
        Playback::Playing | Playback::Buffering => PlaybackStatus::Playing,
        Playback::Paused => PlaybackStatus::Paused,
        Playback::Stopped => PlaybackStatus::Stopped,
    }
}

fn loop_status(r: Repeat) -> LoopStatus {
    match r {
        Repeat::Off => LoopStatus::None,
        Repeat::All => LoopStatus::Playlist,
        Repeat::One => LoopStatus::Track,
    }
}

fn metadata(s: &PlayerState) -> Metadata {
    let Some(c) = &s.current else {
        let mut m = Metadata::new();
        m.set_trackid(Some(TrackId::NO_TRACK));
        return m;
    };
    let meta = &c.item.meta;
    let mut b = Metadata::builder()
        .trackid(track_id(&c.item.uid))
        .title(meta.title.clone());
    if let Some(a) = &meta.artist {
        b = b.artist([a.clone()]);
    }
    if let Some(a) = &meta.album {
        b = b.album(a.clone());
    }
    if let Some(d) = meta.duration_ms {
        b = b.length(Time::from_millis(d as i64));
    }
    if let Some(p) = &c.item.media.hint.path {
        b = b.url(format!("file://{p}"));
    }
    b.build()
}

fn can_next(s: &PlayerState) -> bool {
    s.current
        .as_ref()
        .is_some_and(|c| c.index + 1 < s.queue.length || s.repeat != Repeat::Off)
}

impl RootInterface for Adapter {
    async fn raise(&self) -> fdo::Result<()> {
        if let Some(h) = &self.opts.raise {
            h();
        }
        Ok(())
    }
    async fn quit(&self) -> fdo::Result<()> {
        if let Some(h) = &self.opts.quit {
            h();
        }
        Ok(())
    }
    async fn can_quit(&self) -> fdo::Result<bool> {
        Ok(self.opts.quit.is_some())
    }
    async fn fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn set_fullscreen(&self, _: bool) -> ZResult<()> {
        Ok(())
    }
    async fn can_set_fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn can_raise(&self) -> fdo::Result<bool> {
        Ok(self.opts.raise.is_some())
    }
    async fn has_track_list(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn identity(&self) -> fdo::Result<String> {
        Ok(self.opts.identity.clone())
    }
    async fn desktop_entry(&self) -> fdo::Result<String> {
        Ok(self.opts.desktop_entry.clone())
    }
    async fn supported_uri_schemes(&self) -> fdo::Result<Vec<String>> {
        Ok(vec![])
    }
    async fn supported_mime_types(&self) -> fdo::Result<Vec<String>> {
        Ok(vec![])
    }
}

impl PlayerInterface for Adapter {
    async fn next(&self) -> fdo::Result<()> {
        self.cmd(PlayerCommand::Next)
    }
    async fn previous(&self) -> fdo::Result<()> {
        self.cmd(PlayerCommand::Previous)
    }
    async fn pause(&self) -> fdo::Result<()> {
        self.cmd(PlayerCommand::Pause)
    }
    async fn play_pause(&self) -> fdo::Result<()> {
        self.cmd(PlayerCommand::Toggle)
    }
    async fn stop(&self) -> fdo::Result<()> {
        self.cmd(PlayerCommand::Stop)
    }
    async fn play(&self) -> fdo::Result<()> {
        self.cmd(PlayerCommand::Play)
    }
    async fn seek(&self, offset: Time) -> fdo::Result<()> {
        self.cmd(PlayerCommand::Seek {
            position_ms: None,
            delta_ms: Some(offset.as_millis()),
        })
    }
    async fn set_position(&self, track: TrackId, position: Time) -> fdo::Result<()> {
        // Ignored unless it refers to the current track (MPRIS spec).
        let s = self.player.snapshot();
        let current = s.current.as_ref().map(|c| track_id(&c.item.uid));
        if current.as_ref() != Some(&track) || position.is_negative() {
            return Ok(());
        }
        self.cmd(PlayerCommand::Seek {
            position_ms: Some(position.as_millis() as u64),
            delta_ms: None,
        })
    }
    async fn open_uri(&self, _uri: String) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported("OpenUri".into()))
    }
    async fn playback_status(&self) -> fdo::Result<PlaybackStatus> {
        Ok(status(self.player.snapshot().playback))
    }
    async fn loop_status(&self) -> fdo::Result<LoopStatus> {
        Ok(loop_status(self.player.snapshot().repeat))
    }
    async fn set_loop_status(&self, l: LoopStatus) -> ZResult<()> {
        let r = match l {
            LoopStatus::None => Repeat::Off,
            LoopStatus::Playlist => Repeat::All,
            LoopStatus::Track => Repeat::One,
        };
        let _ = self.player.command(PlayerCommand::SetRepeat(r));
        Ok(())
    }
    async fn rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn set_rate(&self, _: PlaybackRate) -> ZResult<()> {
        Ok(())
    }
    async fn shuffle(&self) -> fdo::Result<bool> {
        Ok(self.player.snapshot().shuffle)
    }
    async fn set_shuffle(&self, on: bool) -> ZResult<()> {
        let _ = self.player.command(PlayerCommand::SetShuffle(on));
        Ok(())
    }
    async fn metadata(&self) -> fdo::Result<Metadata> {
        Ok(metadata(&self.player.snapshot()))
    }
    async fn volume(&self) -> fdo::Result<Volume> {
        Ok(self.player.snapshot().volume)
    }
    async fn set_volume(&self, v: Volume) -> ZResult<()> {
        let _ = self.player.command(PlayerCommand::SetVolume {
            volume: Some(v.clamp(0.0, 1.0)),
            delta: None,
        });
        Ok(())
    }
    async fn position(&self) -> fdo::Result<Time> {
        Ok(Time::from_millis(self.player.position_ms() as i64))
    }
    async fn minimum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn maximum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn can_go_next(&self) -> fdo::Result<bool> {
        Ok(can_next(&self.player.snapshot()))
    }
    async fn can_go_previous(&self) -> fdo::Result<bool> {
        Ok(self.player.snapshot().current.is_some())
    }
    async fn can_play(&self) -> fdo::Result<bool> {
        Ok(self.player.snapshot().queue.length > 0)
    }
    async fn can_pause(&self) -> fdo::Result<bool> {
        Ok(self.player.snapshot().current.is_some())
    }
    async fn can_seek(&self) -> fdo::Result<bool> {
        Ok(self.player.snapshot().current.is_some())
    }
    async fn can_control(&self) -> fdo::Result<bool> {
        Ok(true)
    }
}

/// Properties to announce for a state change touching `fields`.
fn changed(s: &PlayerState, fields: &[String]) -> Vec<Property> {
    let has = |f: &str| fields.iter().any(|x| x == f);
    let mut out = Vec::new();
    if has("playback") {
        out.push(Property::PlaybackStatus(status(s.playback)));
    }
    if has("current") {
        out.push(Property::Metadata(metadata(s)));
    }
    if has("current") || has("queue") || has("repeat") {
        out.push(Property::CanGoNext(can_next(s)));
        out.push(Property::CanGoPrevious(s.current.is_some()));
        out.push(Property::CanPlay(s.queue.length > 0));
        out.push(Property::CanPause(s.current.is_some()));
        out.push(Property::CanSeek(s.current.is_some()));
    }
    if has("repeat") {
        out.push(Property::LoopStatus(loop_status(s.repeat)));
    }
    if has("shuffle") {
        out.push(Property::Shuffle(s.shuffle));
    }
    if has("volume") || has("muted") {
        out.push(Property::Volume(if s.muted { 0.0 } else { s.volume }));
    }
    out
}

async fn serve(
    server: Server<Adapter>,
    mut events: broadcast::Receiver<BackendEvent>,
    mut stop: oneshot::Receiver<()>,
) {
    loop {
        tokio::select! {
            _ = &mut stop => return,
            ev = events.recv() => match ev {
                Ok(BackendEvent::State(sc)) => {
                    let fields: Vec<String> = sc.set.keys().cloned().collect();
                    let s = server.imp().player.snapshot();
                    let props = changed(&s, &fields);
                    if !props.is_empty() && let Err(e) = server.properties_changed(props).await {
                        tracing::debug!(error = %e, "mpris properties_changed");
                    }
                    // A position jump on its own is a seek.
                    if fields.len() == 1 && fields[0] == "position" {
                        let position = Time::from_millis(server.imp().player.position_ms() as i64);
                        let _ = server.emit(Signal::Seeked { position }).await;
                    }
                }
                Ok(BackendEvent::Queue(_) | BackendEvent::Custom { .. } | BackendEvent::Revoked(_)) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let s = server.imp().player.snapshot();
                    let all: Vec<String> = ["playback", "current", "repeat", "shuffle", "volume"]
                        .map(String::from).to_vec();
                    let _ = server.properties_changed(changed(&s, &all)).await;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
}

/// Registers the MPRIS service for `player` on the session bus.
pub fn start(player: Arc<Player>, opts: Options) -> std::io::Result<Handle> {
    let (stop_tx, stop_rx) = oneshot::channel();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("tonearm-mpris".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            rt.block_on(async move {
                let events = player.subscribe();
                let bus = opts.bus_name.clone();
                match Server::new(&bus, Adapter { player, opts }).await {
                    Ok(server) => {
                        let _ = ready_tx.send(Ok(()));
                        serve(server, events, stop_rx).await;
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                    }
                }
            });
        })?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Handle {
            stop: Some(stop_tx),
            thread: Some(thread),
        }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(std::io::Error::other(format!("MPRIS unavailable: {e}")))
        }
        Err(_) => Err(std::io::Error::other("MPRIS thread exited")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_ids_are_valid_object_paths() {
        assert_ne!(track_id("q12"), TrackId::NO_TRACK);
        assert_ne!(track_id("dev-1:é/x"), TrackId::NO_TRACK);
        assert_eq!(track_id("a-b").as_str(), "/org/tonearm/track/ta_b");
    }
}
