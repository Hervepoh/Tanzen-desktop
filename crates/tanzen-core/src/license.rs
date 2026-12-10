//! Vérification des licences signées par l'API (`LicenseSigner`) :
//! `base64url(JSON canonique) . base64url(signature Ed25519 du premier segment)`.
use std::collections::HashMap;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::b64;

/// Version du format accepté par cette application.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicensePayload {
    pub v: u32,
    pub kid: String,
    pub lid: String,
    pub tenant_id: String,
    pub tenant_name: String,
    pub plan: Option<String>,
    #[serde(default)]
    pub modules: Vec<String>,
    pub max_users: Option<u64>,
    pub device_id: String,
    pub device_pub: String,
    pub fp: String,
    pub iat: i64,
    pub nbf: i64,
    pub sub_end: Option<i64>,
    pub offline_days: u32,
    pub refresh_by: i64,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum LicenseError {
    #[error("format de licence invalide")]
    Malformed,
    #[error("clé de signature inconnue ({0}) : mettez l'application à jour")]
    UnknownKey(String),
    #[error("signature invalide")]
    BadSignature,
    #[error("version de licence non prise en charge ({0})")]
    UnsupportedVersion(u32),
    #[error("cette licence a été émise pour un autre poste")]
    WrongDevice,
    #[error("cette licence a été émise pour une autre machine")]
    WrongMachine,
    #[error("cette licence est plus ancienne que celle déjà installée")]
    Outdated,
}

impl LicenseError {
    pub fn code(&self) -> &'static str {
        match self {
            LicenseError::Malformed => "LICENSE_MALFORMED",
            LicenseError::UnknownKey(_) => "LICENSE_UNKNOWN_KEY",
            LicenseError::BadSignature => "LICENSE_BAD_SIGNATURE",
            LicenseError::UnsupportedVersion(_) => "LICENSE_UNSUPPORTED_VERSION",
            LicenseError::WrongDevice => "LICENSE_WRONG_DEVICE",
            LicenseError::WrongMachine => "LICENSE_WRONG_MACHINE",
            LicenseError::Outdated => "LICENSE_OUTDATED",
        }
    }
}

/// Clés publiques de l'API embarquées dans l'application, par identifiant (`kid`).
#[derive(Clone, Default)]
pub struct TrustedKeys(HashMap<String, VerifyingKey>);

impl TrustedKeys {
    /// `"k1:BASE64;k2:BASE64"` (clés publiques Ed25519 en base64 standard, 32 octets).
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut keys = HashMap::new();
        for entry in spec.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let (kid, key) = entry
                .split_once(':')
                .ok_or_else(|| format!("entrée sans « kid: » : {entry}"))?;
            let bytes =
                b64::std_decode(key).ok_or_else(|| format!("clé {kid} : base64 invalide"))?;
            let bytes: [u8; 32] = bytes
                .try_into()
                .map_err(|_| format!("clé {kid} : 32 octets attendus"))?;
            let key = VerifyingKey::from_bytes(&bytes)
                .map_err(|_| format!("clé {kid} : clé Ed25519 invalide"))?;
            keys.insert(kid.trim().to_string(), key);
        }
        Ok(TrustedKeys(keys))
    }

    pub fn insert(&mut self, kid: &str, key: VerifyingKey) {
        self.0.insert(kid.to_string(), key);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Vérifie la signature, la version et le rattachement au poste (clé publique et empreinte).
pub fn verify(
    token: &str,
    keys: &TrustedKeys,
    device_pub: &str,
    fingerprint: &str,
) -> Result<LicensePayload, LicenseError> {
    let token: String = token.chars().filter(|c| !c.is_whitespace()).collect();
    let (body, sig) = token.split_once('.').ok_or(LicenseError::Malformed)?;
    if sig.contains('.') {
        return Err(LicenseError::Malformed);
    }
    let json = b64::url_decode(body).ok_or(LicenseError::Malformed)?;
    // La charge n'est lue qu'après vérification ; seul `kid` est consulté avant, pour choisir la clé.
    let unverified: serde_json::Value =
        serde_json::from_slice(&json).map_err(|_| LicenseError::Malformed)?;
    let kid = unverified
        .get("kid")
        .and_then(|k| k.as_str())
        .ok_or(LicenseError::Malformed)?;
    let key = keys
        .0
        .get(kid)
        .ok_or_else(|| LicenseError::UnknownKey(kid.to_string()))?;
    let sig = b64::url_decode(sig).ok_or(LicenseError::Malformed)?;
    let sig = Signature::from_slice(&sig).map_err(|_| LicenseError::Malformed)?;
    key.verify(body.as_bytes(), &sig)
        .map_err(|_| LicenseError::BadSignature)?;

    let payload: LicensePayload =
        serde_json::from_slice(&json).map_err(|_| LicenseError::Malformed)?;
    if payload.v != FORMAT_VERSION {
        return Err(LicenseError::UnsupportedVersion(payload.v));
    }
    if payload.device_pub != device_pub {
        return Err(LicenseError::WrongDevice);
    }
    if !payload.fp.eq_ignore_ascii_case(fingerprint) {
        return Err(LicenseError::WrongMachine);
    }
    Ok(payload)
}

/// Outils de test : signe une licence comme l'API (JSON aux clés triées).
#[doc(hidden)]
pub mod testing {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    pub fn sign(server: &SigningKey, payload: &LicensePayload) -> String {
        // serde_json::Value trie les clés (BTreeMap) : même forme canonique que l'API.
        let value = serde_json::to_value(payload).unwrap();
        let body = b64::url_encode(serde_json::to_string(&value).unwrap().as_bytes());
        let sig = server.sign(body.as_bytes());
        format!("{body}.{}", b64::url_encode(&sig.to_bytes()))
    }

    pub fn payload(device_pub: &str, fp: &str, iat: i64, offline_days: u32) -> LicensePayload {
        LicensePayload {
            v: FORMAT_VERSION,
            kid: "k1".into(),
            lid: "LIC-TEST".into(),
            tenant_id: "T-001".into(),
            tenant_name: "Coopérative Sutura".into(),
            plan: Some("standard".into()),
            modules: vec!["finance".into()],
            max_users: Some(10),
            device_id: "DSK-1".into(),
            device_pub: device_pub.into(),
            fp: fp.into(),
            iat,
            nbf: iat,
            sub_end: None,
            offline_days,
            refresh_by: iat + i64::from(offline_days) * 86_400,
        }
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::SigningKey;
    use rand_core::OsRng;

    use super::testing::{payload, sign};
    use super::*;

    fn keys(server: &SigningKey) -> TrustedKeys {
        TrustedKeys::parse(&format!(
            "k1:{}",
            b64::std_encode(server.verifying_key().as_bytes())
        ))
        .unwrap()
    }

    #[test]
    fn accepts_a_license_signed_for_this_device() {
        let server = SigningKey::generate(&mut OsRng);
        let p = payload("PUB", "ab", 1000, 30);
        assert_eq!(
            verify(&sign(&server, &p), &keys(&server), "PUB", "AB").unwrap(),
            p
        );
    }

    #[test]
    fn rejects_tampering_other_keys_and_other_devices() {
        let server = SigningKey::generate(&mut OsRng);
        let token = sign(&server, &payload("PUB", "ab", 1000, 30));
        let k = keys(&server);
        let (body, sig) = token.split_once('.').unwrap();
        let forged =
            b64::url_encode(&serde_json::to_vec(&payload("PUB", "ab", 1000, 365)).unwrap());
        assert_eq!(
            verify(&format!("{forged}.{sig}"), &k, "PUB", "ab"),
            Err(LicenseError::BadSignature)
        );
        assert_eq!(verify(body, &k, "PUB", "ab"), Err(LicenseError::Malformed));
        assert_eq!(
            verify(&token, &k, "OTHER", "ab"),
            Err(LicenseError::WrongDevice)
        );
        assert_eq!(
            verify(&token, &k, "PUB", "cd"),
            Err(LicenseError::WrongMachine)
        );
        let other = SigningKey::generate(&mut OsRng);
        assert_eq!(
            verify(&token, &keys(&other), "PUB", "ab"),
            Err(LicenseError::BadSignature)
        );
        assert_eq!(
            verify(&token, &TrustedKeys::default(), "PUB", "ab"),
            Err(LicenseError::UnknownKey("k1".into()))
        );
    }

    #[test]
    fn parses_trusted_keys() {
        assert!(TrustedKeys::parse("").unwrap().is_empty());
        assert!(TrustedKeys::parse("k1:notbase64!").is_err());
        assert!(TrustedKeys::parse("k1").is_err());
    }
}
