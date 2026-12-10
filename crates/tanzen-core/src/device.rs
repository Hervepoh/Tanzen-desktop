//! Clé Ed25519 du poste. La clé privée ne quitte jamais la machine (coffre Windows) ;
//! la clé publique est enregistrée par l'API à l'activation.
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use rand_core::OsRng;

use crate::b64;

pub struct DeviceKey(SigningKey);

impl DeviceKey {
    pub fn generate() -> Self {
        DeviceKey(SigningKey::generate(&mut OsRng))
    }

    pub fn from_seed(seed: &[u8]) -> Option<Self> {
        let bytes: [u8; 32] = seed.try_into().ok()?;
        Some(DeviceKey(SigningKey::from_bytes(&bytes)))
    }

    pub fn seed(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        self.0.verifying_key()
    }

    /// Clé publique en base64 standard (format attendu par l'API).
    pub fn public_b64(&self) -> String {
        b64::std_encode(self.verifying_key().as_bytes())
    }

    /// Signature (base64 standard) du message de renouvellement.
    pub fn sign_refresh(&self, device_id: &str, timestamp: i64) -> String {
        b64::std_encode(
            &self
                .0
                .sign(refresh_message(device_id, timestamp).as_bytes())
                .to_bytes(),
        )
    }
}

/// Message signé pour renouveler la licence : identique à `DesktopLicensing::refreshMessage`.
pub fn refresh_message(device_id: &str, timestamp: i64) -> String {
    format!("tanzen-desktop-refresh\n{device_id}\n{timestamp}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, Verifier};

    #[test]
    fn seed_roundtrip_and_refresh_signature() {
        let key = DeviceKey::generate();
        let again = DeviceKey::from_seed(&key.seed()).unwrap();
        assert_eq!(key.public_b64(), again.public_b64());
        let sig = b64::std_decode(&key.sign_refresh("DSK-1", 1_700_000_000)).unwrap();
        let sig = Signature::from_slice(&sig).unwrap();
        assert!(
            key.verifying_key()
                .verify(b"tanzen-desktop-refresh\nDSK-1\n1700000000", &sig)
                .is_ok()
        );
        assert!(DeviceKey::from_seed(&[1, 2, 3]).is_none());
    }
}
