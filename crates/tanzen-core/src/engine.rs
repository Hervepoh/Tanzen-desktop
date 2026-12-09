//! Point d'entrée du cœur : ce que l'application appelle (commandes Tauri).
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rand_core::{OsRng, RngCore};
use serde::Serialize;

use crate::CoreError;
use crate::clock::{ROLLBACK_TOLERANCE, observe};
use crate::codes;
use crate::device::DeviceKey;
use crate::license::{self, LicenseError, LicensePayload, TrustedKeys};
use crate::state::{
    CLOCK_KEY, DEVICE_KEY, LATEST_IAT_KEY, LocalState, STATE_KEY, SecretStore, StateFile,
};
use crate::status::{Facts, LicenseStatus, evaluate};

/// Preuve de possession de la clé du poste, envoyée à `POST desktop/devices/refresh`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshProof {
    pub device_id: String,
    pub timestamp: i64,
    pub signature: String,
}

pub struct Licensing {
    secrets: Arc<dyn SecretStore>,
    file: StateFile,
    keys: TrustedKeys,
    fingerprint: String,
    lock: Mutex<()>,
}

type Result<T> = std::result::Result<T, CoreError>;

fn storage(e: String) -> CoreError {
    CoreError::Storage(e)
}

impl Licensing {
    pub fn new(
        secrets: Arc<dyn SecretStore>,
        state_path: PathBuf,
        keys: TrustedKeys,
        fingerprint: String,
    ) -> Self {
        Licensing {
            secrets,
            file: StateFile::new(state_path),
            keys,
            fingerprint: fingerprint.to_lowercase(),
            lock: Mutex::new(()),
        }
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Clé du poste, créée au premier lancement.
    fn device_key(&self) -> Result<DeviceKey> {
        if let Some(seed) = self.secrets.get(DEVICE_KEY).map_err(storage)?
            && let Some(key) = DeviceKey::from_seed(&seed)
        {
            return Ok(key);
        }
        let key = DeviceKey::generate();
        self.secrets.set(DEVICE_KEY, &key.seed()).map_err(storage)?;
        Ok(key)
    }

    pub fn public_key(&self) -> Result<String> {
        Ok(self.device_key()?.public_b64())
    }

    fn state_key(&self) -> Result<Vec<u8>> {
        if let Some(key) = self.secrets.get(STATE_KEY).map_err(storage)? {
            return Ok(key);
        }
        let mut key = vec![0u8; 32];
        OsRng.fill_bytes(&mut key);
        self.secrets.set(STATE_KEY, &key).map_err(storage)?;
        Ok(key)
    }

    /// État courant ; le point haut est le plus grand du fichier et du coffre.
    fn load(&self) -> Result<LocalState> {
        let key = self.state_key()?;
        let loaded = self.file.load(&key);
        let mut state = loaded.state;
        state.high_water = state.high_water.max(self.secret_i64(CLOCK_KEY)?);
        state.latest_iat = state.latest_iat.max(self.secret_i64(LATEST_IAT_KEY)?);
        if loaded.tampered && !state.integrity_hold {
            state.integrity_hold = true;
            self.save(&state)?;
        }
        Ok(state)
    }

    fn save(&self, state: &LocalState) -> Result<()> {
        self.file.save(&self.state_key()?, state).map_err(storage)?;
        self.secrets
            .set(CLOCK_KEY, &state.high_water.to_le_bytes())
            .map_err(storage)?;
        self.secrets
            .set(LATEST_IAT_KEY, &state.latest_iat.to_le_bytes())
            .map_err(storage)
    }

    fn secret_i64(&self, key: &str) -> Result<i64> {
        Ok(self
            .secrets
            .get(key)
            .map_err(storage)?
            .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
            .map_or(0, i64::from_le_bytes))
    }

    fn payload(&self, state: &LocalState) -> Result<Option<LicensePayload>> {
        let Some(token) = &state.license else {
            return Ok(None);
        };
        let public = self.public_key()?;
        Ok(license::verify(token, &self.keys, &public, &self.fingerprint).ok())
    }

    /// État de la licence à l'heure système `now` (secondes Unix) ; fait avancer le point haut.
    pub fn status(&self, now: i64) -> Result<LicenseStatus> {
        let _guard = self.lock.lock().unwrap();
        let mut state = self.load()?;
        let clock = observe(now, state.high_water);
        if clock.effective_now > state.high_water {
            state.high_water = clock.effective_now;
            self.save(&state)?;
        }
        let payload = self.payload(&state)?;
        Ok(evaluate(Facts {
            license: payload.as_ref(),
            clock,
            deactivated: state.deactivated,
            tampered: state.integrity_hold,
        }))
    }

    /// Code `TZA1.` à saisir dans le backoffice quand le poste n'a pas de réseau.
    pub fn activation_code(&self, name: &str, app_version: &str, os: &str) -> Result<String> {
        Ok(codes::activation_code(
            name,
            &self.fingerprint,
            &self.public_key()?,
            app_version,
            os,
        ))
    }

    /// Installe une licence reçue de l'API (activation, renouvellement, fichier ou code).
    pub fn install(&self, token: &str, now: i64) -> Result<LicenseStatus> {
        {
            let _guard = self.lock.lock().unwrap();
            let public = self.public_key()?;
            let payload = license::verify(token, &self.keys, &public, &self.fingerprint)?;
            let mut state = self.load()?;
            // Le coffre garde l'émission la plus récente : réinstaller une ancienne licence
            // (après avoir effacé le fichier d'état) ne la remplace pas.
            if payload.iat < state.latest_iat {
                return Err(LicenseError::Outdated.into());
            }
            // `iat` est l'heure du serveur, signée. Seule une licence PLUS RÉCENTE que toutes
            // celles déjà vues peut ramener un point haut situé au-delà (horloge réglée dans le
            // futur par erreur) ; sinon le point haut ne fait qu'avancer.
            state.high_water = if payload.iat > state.latest_iat
                && state.high_water > payload.iat + ROLLBACK_TOLERANCE
            {
                payload.iat
            } else {
                state.high_water.max(payload.iat)
            };
            state.latest_iat = payload.iat;
            state.license = Some(token.split_whitespace().collect());
            state.device_id = Some(payload.device_id);
            state.deactivated = false;
            state.integrity_hold = false;
            self.save(&state)?;
        }
        self.status(now)
    }

    /// Preuve pour un renouvellement : horodatage strictement croissant, signé par le poste.
    pub fn refresh_proof(&self, now: i64) -> Result<RefreshProof> {
        let _guard = self.lock.lock().unwrap();
        let mut state = self.load()?;
        let device_id = state.device_id.clone().ok_or(CoreError::NotActivated)?;
        let timestamp = now.max(state.last_signed_at + 1);
        state.last_signed_at = timestamp;
        self.save(&state)?;
        let signature = self.device_key()?.sign_refresh(&device_id, timestamp);
        Ok(RefreshProof {
            device_id,
            timestamp,
            signature,
        })
    }

    /// Code `TZR1.` : renouvellement depuis le backoffice quand le poste n'a pas de réseau.
    pub fn renewal_code(&self, now: i64) -> Result<String> {
        let proof = self.refresh_proof(now)?;
        Ok(codes::renewal_code(
            &proof.device_id,
            proof.timestamp,
            &proof.signature,
        ))
    }

    /// L'API a répondu `DEVICE_DEACTIVATED` : lecture seule définitive sur ce poste.
    pub fn mark_deactivated(&self) -> Result<()> {
        let _guard = self.lock.lock().unwrap();
        let mut state = self.load()?;
        state.deactivated = true;
        self.save(&state)
    }
}
