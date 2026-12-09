//! État local du poste.
//!
//! - Secrets (coffre Windows en production, via `SecretStore`) : graine de la clé du poste,
//!   clé d'intégrité de l'état, et copie du point haut de l'horloge.
//! - Fichier `license-state.json` (dossier de l'application) : licence, identifiant du poste,
//!   point haut, dernier horodatage signé, poste désactivé. Il est scellé par un HMAC : une
//!   modification à la main (pour effacer le point haut, par exemple) passe le poste en lecture
//!   seule jusqu'au prochain renouvellement en ligne.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub const DEVICE_KEY: &str = "device-key";
pub const STATE_KEY: &str = "state-key";
pub const CLOCK_KEY: &str = "clock-high-water";
pub const LATEST_IAT_KEY: &str = "license-latest-iat";

/// Coffre de secrets : Gestionnaire d'identifiants Windows en production, mémoire en test.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String>;
    fn set(&self, key: &str, value: &[u8]) -> Result<(), String>;
    fn remove(&self, key: &str) -> Result<(), String>;
}

#[derive(Default)]
pub struct MemorySecretStore(Mutex<HashMap<String, Vec<u8>>>);

impl SecretStore for MemorySecretStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &[u8]) -> Result<(), String> {
        self.0.lock().unwrap().insert(key.into(), value.to_vec());
        Ok(())
    }
    fn remove(&self, key: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalState {
    pub device_id: Option<String>,
    pub license: Option<String>,
    pub high_water: i64,
    pub last_signed_at: i64,
    /// Émission (`iat`) de la licence la plus récente jamais installée sur ce poste.
    #[serde(default)]
    pub latest_iat: i64,
    pub deactivated: bool,
    /// Scellé rompu : lecture seule jusqu'à la prochaine licence reçue du serveur.
    #[serde(default)]
    pub integrity_hold: bool,
}

#[derive(Serialize, Deserialize)]
struct Sealed {
    state: LocalState,
    mac: String,
}

pub struct StateFile {
    path: PathBuf,
}

/// Résultat d'une lecture : l'état, et s'il a été modifié hors de l'application.
pub struct Loaded {
    pub state: LocalState,
    pub tampered: bool,
}

impl StateFile {
    pub fn new(path: PathBuf) -> Self {
        StateFile { path }
    }

    pub fn load(&self, key: &[u8]) -> Loaded {
        let Ok(bytes) = std::fs::read(&self.path) else {
            return Loaded {
                state: LocalState::default(),
                tampered: false,
            };
        };
        match serde_json::from_slice::<Sealed>(&bytes) {
            Ok(sealed)
                if mac(key, &sealed.state)
                    .verify_slice(&hex::decode(&sealed.mac).unwrap_or_default())
                    .is_ok() =>
            {
                Loaded {
                    state: sealed.state,
                    tampered: false,
                }
            }
            // Contenu conservé (licence lisible), mais signalé.
            Ok(sealed) => Loaded {
                state: sealed.state,
                tampered: true,
            },
            Err(_) => Loaded {
                state: LocalState::default(),
                tampered: true,
            },
        }
    }

    pub fn save(&self, key: &[u8], state: &LocalState) -> Result<(), String> {
        let sealed = Sealed {
            state: state.clone(),
            mac: hex::encode(mac(key, state).finalize().into_bytes()),
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        // Écriture atomique : fichier temporaire puis renommage.
        let tmp = self.path.with_extension("tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&sealed).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }
}

fn mac(key: &[u8], state: &LocalState) -> Hmac<Sha256> {
    let mut m =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC accepte toute longueur de clé");
    m.update(b"tanzen-desktop-state-v1\n");
    m.update(&serde_json::to_vec(state).expect("JSON"));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_state_roundtrip_and_tamper_detection() {
        let dir = tempfile::tempdir().unwrap();
        let file = StateFile::new(dir.path().join("license-state.json"));
        let key = [7u8; 32];
        assert!(!file.load(&key).tampered);
        let state = LocalState {
            device_id: Some("DSK-1".into()),
            high_water: 500,
            ..Default::default()
        };
        file.save(&key, &state).unwrap();
        let loaded = file.load(&key);
        assert_eq!((loaded.state, loaded.tampered), (state, false));

        let text = std::fs::read_to_string(dir.path().join("license-state.json")).unwrap();
        std::fs::write(
            dir.path().join("license-state.json"),
            text.replace("500", "1"),
        )
        .unwrap();
        let loaded = file.load(&key);
        assert!(loaded.tampered);
    }
}
