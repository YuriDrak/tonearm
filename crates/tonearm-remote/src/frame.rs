//! WebSocket framing, Noise handshakes and the encrypted envelope channel
//! (PROTOCOL.md §4, §5, §6).

use crate::error::{RemoteError, Result};
use crate::id::{Identity, NOISE_PAIR, NOISE_SESSION};
use crate::pairing::{PAIR_PROLOGUE, SESSION_PROLOGUE};
use crate::wire::{Envelope, MAX_NOISE_FRAME, MAX_PLAINTEXT};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

/// WebSocket limits: nothing larger than one Noise frame (plus slack) is ever buffered.
pub(crate) fn ws_config() -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MAX_NOISE_FRAME + 1024))
        .max_frame_size(Some(MAX_NOISE_FRAME + 1024))
}

pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Io for T {}

pub(crate) async fn send_raw<S: Io>(ws: &mut WebSocketStream<S>, data: Vec<u8>) -> Result<()> {
    ws.send(Message::Binary(data.into())).await?;
    Ok(())
}

/// Receives the next binary frame, skipping control frames.
pub(crate) async fn recv_raw<S: Io>(ws: &mut WebSocketStream<S>, max: usize) -> Result<Vec<u8>> {
    loop {
        match ws.next().await {
            None => return Err(RemoteError::Closed(None)),
            Some(Err(e)) => return Err(e.into()),
            Some(Ok(Message::Binary(b))) => {
                if b.len() > max {
                    return Err(RemoteError::Protocol(format!(
                        "frame of {} bytes exceeds {max}",
                        b.len()
                    )));
                }
                return Ok(b.to_vec());
            }
            Some(Ok(Message::Text(_))) => return Err(RemoteError::Protocol("text frame".into())),
            Some(Ok(Message::Close(f))) => {
                return Err(RemoteError::Closed(f.map(|f| u16::from(f.code))));
            }
            Some(Ok(_)) => continue, // ping, pong, raw frame
        }
    }
}

pub(crate) async fn close<S: Io>(ws: &mut WebSocketStream<S>, code: u16, reason: &str) {
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: reason.to_owned().into(),
    };
    let _ = ws.close(Some(frame)).await;
}

pub(crate) enum HandshakeKind<'a> {
    Session,
    Pair { psk: &'a [u8; 32] },
}

/// Runs a Noise XX (or XXpsk3) handshake. `verify` is called with the peer's
/// static key as soon as it is known, before this side reveals anything else.
pub(crate) async fn handshake<S: Io>(
    ws: &mut WebSocketStream<S>,
    identity: &Identity,
    initiator: bool,
    kind: HandshakeKind<'_>,
    mut verify: impl FnMut(&[u8; 32]) -> Result<()>,
) -> Result<(Secure, [u8; 32])> {
    let (params, prologue) = match kind {
        HandshakeKind::Session => (NOISE_SESSION, SESSION_PROLOGUE),
        HandshakeKind::Pair { .. } => (NOISE_PAIR, PAIR_PROLOGUE),
    };
    let mut builder = snow::Builder::new(params.parse()?)
        .local_private_key(identity.private_key())?
        .prologue(prologue)?;
    if let HandshakeKind::Pair { psk } = kind {
        builder = builder.psk(3, psk)?;
    }
    let mut hs = if initiator {
        builder.build_initiator()?
    } else {
        builder.build_responder()?
    };
    let mut buf = vec![0u8; MAX_NOISE_FRAME];
    let mut verified: Option<[u8; 32]> = None;
    while !hs.is_handshake_finished() {
        if hs.is_my_turn() {
            let n = hs.write_message(&[], &mut buf)?;
            send_raw(ws, buf[..n].to_vec()).await?;
        } else {
            let msg = recv_raw(ws, MAX_NOISE_FRAME).await?;
            hs.read_message(&msg, &mut buf)?;
        }
        if verified.is_none()
            && let Some(rs) = hs.get_remote_static()
        {
            let key: [u8; 32] = rs
                .try_into()
                .map_err(|_| RemoteError::Protocol("bad static key length".into()))?;
            verify(&key)?;
            verified = Some(key);
        }
    }
    let key = verified
        .ok_or_else(|| RemoteError::Protocol("handshake ended without static key".into()))?;
    Ok((
        Secure {
            transport: hs.into_transport_mode()?,
            buf,
        },
        key,
    ))
}

/// Encrypts and decrypts envelopes after the handshake.
pub(crate) struct Secure {
    transport: snow::TransportState,
    buf: Vec<u8>,
}

impl std::fmt::Debug for Secure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secure")
    }
}

impl Secure {
    pub(crate) fn seal(&mut self, env: &Envelope) -> Result<Vec<u8>> {
        let pt = serde_json::to_vec(env)?;
        if pt.len() > MAX_PLAINTEXT {
            return Err(RemoteError::Protocol(format!(
                "message of {} bytes exceeds frame limit",
                pt.len()
            )));
        }
        let n = self.transport.write_message(&pt, &mut self.buf)?;
        Ok(self.buf[..n].to_vec())
    }

    /// Decrypts a frame. `Err(Noise)` means decryption failed (close 4002);
    /// `Err(Json)` means the plaintext is not a valid envelope.
    pub(crate) fn open(&mut self, ct: &[u8]) -> Result<Envelope> {
        let n = self.transport.read_message(ct, &mut self.buf)?;
        Ok(serde_json::from_slice(&self.buf[..n])?)
    }
}
