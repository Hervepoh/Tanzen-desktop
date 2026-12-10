//! Cœur de Tanzen Desktop : licences signées, identité du poste, codes hors ligne,
//! anti-retour d'horloge et état local protégé. Sans dépendance à Tauri ni au réseau,
//! pour être testé sur toutes les plateformes.

pub mod b64;
pub mod clock;
pub mod codes;
pub mod device;
pub mod engine;
pub mod fingerprint;
pub mod license;
pub mod localdb;
pub mod state;
pub mod status;
pub mod sync;

pub use engine::{Licensing, RefreshProof};
pub use license::{LicenseError, LicensePayload, TrustedKeys};
pub use rand_core;
pub use state::{MemorySecretStore, SecretStore};
pub use status::{LicenseStatus, Mode, ReadOnlyReason};

/// Erreurs remontées à l'interface (message en français, code stable).
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("licence refusée : {0}")]
    License(#[from] LicenseError),
    #[error("stockage local : {0}")]
    Storage(String),
    #[error("le poste n'est pas encore activé")]
    NotActivated,
}

impl CoreError {
    pub fn code(&self) -> &'static str {
        match self {
            CoreError::License(e) => e.code(),
            CoreError::Storage(_) => "STORAGE_ERROR",
            CoreError::NotActivated => "NOT_ACTIVATED",
        }
    }
}
