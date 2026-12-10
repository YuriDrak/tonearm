//! Linux integration (ARCHITECTURE.md §7.5).
//!
//! [`mpris::start`] exports the player on the session bus as
//! `org.mpris.MediaPlayer2.<name>`, so media keys, desktop media widgets
//! (KDE, GNOME), `playerctl` and scrobblers can control it.

pub mod mpris;
