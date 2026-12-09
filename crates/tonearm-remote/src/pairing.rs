//! Pairing window, code generation and PAKE-to-PSK derivation (PROTOCOL.md §6).

use hkdf::Hkdf;
use rand::Rng;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity as PakeIdentity, Password, Spake2};
use std::time::{Duration, Instant};

/// Default lifetime of a pairing window.
pub const WINDOW_TTL: Duration = Duration::from_secs(120);
/// Failed attempts allowed per window.
pub const MAX_ATTEMPTS: u8 = 3;

const PAKE_IDENTITY: &[u8] = b"tonearm-remote/1 pair";
const PSK_INFO: &[u8] = b"tonearm-remote/1 psk";
pub(crate) const PAIR_PROLOGUE: &[u8] = b"tonearm-remote/1 pair";
pub(crate) const SESSION_PROLOGUE: &[u8] = b"tonearm-remote/1 session";

/// A 6-digit code, uniformly random.
pub fn generate_code() -> String {
    format!("{:06}", rand::thread_rng().gen_range(0..1_000_000u32))
}

/// Normalises user input: strips spaces and dashes. Returns `None` unless 6 digits remain.
pub fn normalise_code(input: &str) -> Option<String> {
    let digits: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// Starts the symmetric SPAKE2 exchange for `code`. Returns the state and the outbound message.
pub(crate) fn pake_start(code: &str) -> (Spake2<Ed25519Group>, Vec<u8>) {
    Spake2::<Ed25519Group>::start_symmetric(
        &Password::new(code.as_bytes()),
        &PakeIdentity::new(PAKE_IDENTITY),
    )
}

/// Derives the Noise PSK from the PAKE key.
pub(crate) fn psk_from_pake(k: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(None, k)
        .expand(PSK_INFO, &mut out)
        .expect("32 bytes is a valid HKDF length");
    out
}

/// State of an open pairing window on a player.
#[derive(Debug, Clone)]
pub struct PairingWindow {
    code: String,
    expires: Instant,
    attempts_left: u8,
}

impl PairingWindow {
    pub fn open(ttl: Duration) -> Self {
        PairingWindow {
            code: generate_code(),
            expires: Instant::now() + ttl,
            attempts_left: MAX_ATTEMPTS,
        }
    }

    /// For tests: a window with a known code.
    pub fn with_code(code: &str, ttl: Duration) -> Self {
        PairingWindow {
            code: code.to_owned(),
            expires: Instant::now() + ttl,
            attempts_left: MAX_ATTEMPTS,
        }
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn is_open(&self) -> bool {
        self.attempts_left > 0 && Instant::now() < self.expires
    }

    /// Records a failed attempt. Returns true if the window is still open.
    pub fn fail(&mut self) -> bool {
        self.attempts_left = self.attempts_left.saturating_sub(1);
        self.is_open()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_six_digits() {
        for _ in 0..100 {
            let c = generate_code();
            assert_eq!(c.len(), 6);
            assert!(c.bytes().all(|b| b.is_ascii_digit()));
        }
        assert_eq!(normalise_code(" 123-456 ").as_deref(), Some("123456"));
        assert!(normalise_code("12345").is_none());
        assert!(normalise_code("12a456").is_none());
    }

    #[test]
    fn same_code_gives_same_psk_and_different_code_does_not() {
        let (a, ma) = pake_start("123456");
        let (b, mb) = pake_start("123456");
        let ka = a.finish(&mb).unwrap();
        let kb = b.finish(&ma).unwrap();
        assert_eq!(psk_from_pake(&ka), psk_from_pake(&kb));

        let (c, mc) = pake_start("123456");
        let (d, md) = pake_start("654321");
        let kc = c.finish(&md).unwrap();
        let kd = d.finish(&mc).unwrap();
        assert_ne!(psk_from_pake(&kc), psk_from_pake(&kd));
    }

    #[test]
    fn window_closes_after_max_attempts() {
        let mut w = PairingWindow::with_code("000000", WINDOW_TTL);
        assert!(w.fail());
        assert!(w.fail());
        assert!(!w.fail());
        assert!(!w.is_open());
        assert!(!PairingWindow::with_code("1", Duration::ZERO).is_open());
    }
}
