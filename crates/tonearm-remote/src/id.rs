//! Static identities and device IDs (PROTOCOL.md §2).

use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

/// Noise parameters for pinned sessions.
pub(crate) const NOISE_SESSION: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
/// Noise parameters for pairing.
pub(crate) const NOISE_PAIR: &str = "Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s";

/// Self-certifying device identifier: base32 of the first 10 bytes of
/// `SHA-256(static public key)`, lowercase, 16 characters.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DeviceId(String);

impl DeviceId {
    pub fn from_public_key(public_key: &[u8]) -> Self {
        let digest = Sha256::digest(public_key);
        DeviceId(BASE32_NOPAD.encode(&digest[..10]).to_ascii_lowercase())
    }

    /// Parses and validates a textual device ID.
    pub fn parse(s: &str) -> Option<Self> {
        let up = s.to_ascii_uppercase();
        match BASE32_NOPAD.decode(up.as_bytes()) {
            Ok(bytes) if bytes.len() == 10 && s.len() == 16 => {
                Some(DeviceId(s.to_ascii_lowercase()))
            }
            _ => None,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True when `public_key` hashes to this ID.
    pub fn matches(&self, public_key: &[u8]) -> bool {
        DeviceId::from_public_key(public_key) == *self
    }
}

impl TryFrom<String> for DeviceId {
    type Error = String;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        DeviceId::parse(&s).ok_or_else(|| format!("invalid device id {s:?}"))
    }
}

impl From<DeviceId> for String {
    fn from(d: DeviceId) -> String {
        d.0
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.0)
    }
}

/// A long-term X25519 key pair. The private half never leaves this struct
/// except through [`Identity::to_secret_string`], meant for a secret store.
#[derive(Clone)]
pub struct Identity {
    private: [u8; 32],
    public: [u8; 32],
}

impl Identity {
    /// Generates a new random identity.
    pub fn generate() -> Self {
        let params = NOISE_SESSION.parse().expect("valid noise params");
        let kp = snow::Builder::new(params)
            .generate_keypair()
            .expect("default resolver provides x25519 and rng");
        Identity {
            private: kp.private.try_into().expect("32-byte key"),
            public: kp.public.try_into().expect("32-byte key"),
        }
    }

    pub fn public_key(&self) -> &[u8; 32] {
        &self.public
    }

    pub(crate) fn private_key(&self) -> &[u8; 32] {
        &self.private
    }

    pub fn device_id(&self) -> DeviceId {
        DeviceId::from_public_key(&self.public)
    }

    /// Serialises the key pair for a platform secret store.
    pub fn to_secret_string(&self) -> String {
        let mut both = [0u8; 64];
        both[..32].copy_from_slice(&self.private);
        both[32..].copy_from_slice(&self.public);
        BASE64URL_NOPAD.encode(&both)
    }

    /// Inverse of [`Identity::to_secret_string`].
    pub fn from_secret_string(s: &str) -> Option<Self> {
        let bytes = BASE64URL_NOPAD.decode(s.as_bytes()).ok()?;
        if bytes.len() != 64 {
            return None;
        }
        Some(Identity {
            private: bytes[..32].try_into().ok()?,
            public: bytes[32..].try_into().ok()?,
        })
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("device_id", &self.device_id())
            .field("private", &"<redacted>")
            .finish()
    }
}

/// Serde helper: 32-byte keys as base64url.
pub(crate) mod key_b64 {
    use data_encoding::BASE64URL_NOPAD;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(k: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64URL_NOPAD.encode(k))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        let v = BASE64URL_NOPAD
            .decode(s.as_bytes())
            .map_err(D::Error::custom)?;
        v.try_into()
            .map_err(|_| D::Error::custom("expected 32 bytes"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_is_16_lowercase_base32_chars_and_self_certifying() {
        let id = Identity::generate();
        let d = id.device_id();
        assert_eq!(d.as_str().len(), 16);
        assert!(
            d.as_str()
                .chars()
                .all(|c| c.is_ascii_lowercase() || ('2'..='7').contains(&c))
        );
        assert!(d.matches(id.public_key()));
        assert!(!d.matches(Identity::generate().public_key()));
        assert_eq!(DeviceId::parse(d.as_str()), Some(d.clone()));
        assert_eq!(DeviceId::parse(&d.as_str().to_uppercase()), Some(d));
    }

    #[test]
    fn rejects_malformed_ids() {
        assert!(DeviceId::parse("short").is_none());
        assert!(DeviceId::parse("0000000000000000").is_none()); // '0' is not base32
        assert!(serde_json::from_str::<DeviceId>("\"nope\"").is_err());
    }

    #[test]
    fn identity_round_trips_through_secret_string() {
        let id = Identity::generate();
        let back = Identity::from_secret_string(&id.to_secret_string()).unwrap();
        assert_eq!(back.public_key(), id.public_key());
        assert_eq!(back.private_key(), id.private_key());
        assert!(!format!("{id:?}").contains(&id.to_secret_string()));
    }
}
