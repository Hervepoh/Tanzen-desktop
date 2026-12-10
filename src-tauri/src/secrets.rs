//! Coffre des secrets.
//!
//! Windows : Gestionnaire d'identifiants (protégé par DPAPI, lié à la session Windows).
//! Autres systèmes (développement uniquement) : fichier dans le dossier de l'application.
use tanzen_core::SecretStore;

/// Deux espaces séparés : les secrets de licence ne sont JAMAIS lisibles par l'interface web.
pub const LICENSE_SERVICE: &str = "tanzen-desktop/license";
pub const WEB_SERVICE: &str = "tanzen-desktop/web";

#[cfg(windows)]
pub struct VaultStore {
    service: &'static str,
}

#[cfg(windows)]
impl VaultStore {
    pub fn new(service: &'static str, _dir: std::path::PathBuf) -> Self {
        VaultStore { service }
    }

    fn entry(&self, key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(self.service, key).map_err(|e| e.to_string())
    }
}

#[cfg(windows)]
impl SecretStore for VaultStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        match self.entry(key)?.get_secret() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn set(&self, key: &str, value: &[u8]) -> Result<(), String> {
        self.entry(key)?
            .set_secret(value)
            .map_err(|e| e.to_string())
    }
    fn remove(&self, key: &str) -> Result<(), String> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(not(windows))]
pub struct VaultStore {
    path: std::path::PathBuf,
    lock: std::sync::Mutex<()>,
}

#[cfg(not(windows))]
impl VaultStore {
    pub fn new(service: &'static str, dir: std::path::PathBuf) -> Self {
        let name = service.replace('/', "-");
        VaultStore {
            path: dir.join(format!("{name}.dev-secrets.json")),
            lock: std::sync::Mutex::new(()),
        }
    }

    fn read(&self) -> std::collections::BTreeMap<String, String> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn write(&self, map: &std::collections::BTreeMap<String, String>) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(
            &self.path,
            serde_json::to_vec(map).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
impl SecretStore for VaultStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let _g = self.lock.lock().unwrap();
        Ok(self
            .read()
            .get(key)
            .and_then(|v| tanzen_core::b64::std_decode(v)))
    }
    fn set(&self, key: &str, value: &[u8]) -> Result<(), String> {
        let _g = self.lock.lock().unwrap();
        let mut map = self.read();
        map.insert(key.into(), tanzen_core::b64::std_encode(value));
        self.write(&map)
    }
    fn remove(&self, key: &str) -> Result<(), String> {
        let _g = self.lock.lock().unwrap();
        let mut map = self.read();
        map.remove(key);
        self.write(&map)
    }
}
