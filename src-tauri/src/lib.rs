//! Application Tanzen Desktop (Tauri 2). La logique critique (licence, identité du poste,
//! horloge) vit dans `tanzen-core` ; ce module la relie à Windows et à l'interface.
mod api;
mod secrets;
mod store;
mod updater;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::json;
use tanzen_core::localdb::LocalDb;
use tanzen_core::{CoreError, LicenseStatus, Licensing, SecretStore, TrustedKeys};
use tauri::Manager;

use crate::api::{Api, ApiError};
use crate::secrets::{LICENSE_SERVICE, VaultStore, WEB_SERVICE};

/// URL de l'API, fixée au build (`TANZEN_API_BASE_URL`).
const API_BASE_URL: &str = match option_env!("TANZEN_API_BASE_URL") {
    Some(url) => url,
    None => "https://app.tanzen.cm/api/v1",
};

/// Clés publiques de signature des licences, fixées au build : `k1:BASE64;k2:BASE64`.
const LICENSE_KEYS: &str = match option_env!("TANZEN_LICENSE_KEYS") {
    Some(keys) => keys,
    None => "",
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub(crate) struct AppState {
    licensing: Licensing,
    web_secrets: VaultStore,
    api: Api,
    /// Base locale chiffrée (erreur gardée pour l'afficher : clé perdue, fichier abîmé).
    db: Result<LocalDb, String>,
    /// Une seule synchro ou unité de travail à la fois.
    sync_lock: tokio::sync::Mutex<()>,
}

/// Erreur remise à l'interface : code stable et message en français.
#[derive(Debug, Serialize)]
pub(crate) struct CommandError {
    pub(crate) code: String,
    pub(crate) message: String,
    /// Statut HTTP de l'API à l'origine de l'erreur (0 : erreur locale ou réseau).
    pub(crate) status: u16,
}

impl From<CoreError> for CommandError {
    fn from(e: CoreError) -> Self {
        CommandError {
            code: e.code().into(),
            message: e.to_string(),
            status: 0,
        }
    }
}

impl From<ApiError> for CommandError {
    fn from(e: ApiError) -> Self {
        CommandError {
            code: e.code,
            message: e.message,
            status: e.status,
        }
    }
}

pub(crate) type CmdResult<T> = Result<T, CommandError>;

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn os_label() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: &'static str,
    api_base_url: &'static str,
    license_keys_embedded: bool,
    fingerprint: String,
}

#[tauri::command]
fn app_info(state: tauri::State<'_, AppState>) -> AppInfo {
    AppInfo {
        version: APP_VERSION,
        api_base_url: API_BASE_URL,
        license_keys_embedded: !LICENSE_KEYS.trim().is_empty(),
        fingerprint: state.licensing.fingerprint().to_string(),
    }
}

#[tauri::command]
fn license_status(state: tauri::State<'_, AppState>) -> CmdResult<LicenseStatus> {
    Ok(state.licensing.status(now())?)
}

/// Code `TZA1.` à saisir dans Tanzen (Paramètres > Hors ligne > Postes) sur un appareil connecté.
#[tauri::command]
fn activation_code(state: tauri::State<'_, AppState>, name: String) -> CmdResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(CommandError {
            code: "VALIDATION_ERROR".into(),
            message: "Nom du poste requis (100 caractères au plus).".into(),
            status: 422,
        });
    }
    Ok(state
        .licensing
        .activation_code(name, APP_VERSION, &os_label())?)
}

/// Licence collée par l'utilisateur (fichier téléchargé depuis le backoffice).
#[tauri::command]
fn install_license(state: tauri::State<'_, AppState>, token: String) -> CmdResult<LicenseStatus> {
    Ok(state.licensing.install(&token, now())?)
}

/// Code `TZR1.` : renouvellement depuis un appareil connecté, sans réseau sur le poste.
#[tauri::command]
fn renewal_code(state: tauri::State<'_, AppState>) -> CmdResult<String> {
    Ok(state.licensing.renewal_code(now())?)
}

/// Activation en ligne, avec le jeton de session d'un gestionnaire des postes.
#[tauri::command]
async fn activate_online(
    state: tauri::State<'_, AppState>,
    api_token: String,
    name: String,
) -> CmdResult<LicenseStatus> {
    let body = json!({
        "name": name.trim(),
        "fingerprint": state.licensing.fingerprint(),
        "publicKey": state.licensing.public_key()?,
        "appVersion": APP_VERSION,
        "os": os_label(),
    });
    let token = state
        .api
        .post_for_license("desktop/devices/activate", &api_token, body)
        .await?;
    Ok(state.licensing.install(&token, now())?)
}

/// Renouvellement en ligne de la licence (tout compte connecté de l'organisation).
pub(crate) async fn refresh_license(state: &AppState) -> CmdResult<LicenseStatus> {
    use tanzen_core::SecretStore;
    let token = state
        .web_secrets
        .get("tanzen.token")
        .ok()
        .flatten()
        .and_then(|v| String::from_utf8(v).ok())
        .ok_or(CommandError {
            code: "UNAUTHENTICATED".into(),
            message: "Connectez-vous pour renouveler la licence.".into(),
            status: 401,
        })?;
    let proof = state.licensing.refresh_proof(now())?;
    match state
        .api
        .post_for_license(
            "desktop/devices/refresh",
            &token,
            serde_json::to_value(&proof).unwrap(),
        )
        .await
    {
        Ok(license) => Ok(state.licensing.install(&license, now())?),
        Err(e) if e.code == "DEVICE_DEACTIVATED" => {
            state.licensing.mark_deactivated()?;
            Err(e.into())
        }
        Err(e) => Err(e.into()),
    }
}

#[tauri::command]
async fn refresh_online(state: tauri::State<'_, AppState>) -> CmdResult<LicenseStatus> {
    refresh_license(&state).await
}

fn storage_error(message: String) -> CommandError {
    CommandError {
        code: "STORAGE_ERROR".into(),
        message,
        status: 0,
    }
}

/// Stockage sécurisé de l'interface web (`SecureStorage`, phase 0) : jeton de session.
/// Espace distinct de celui des secrets de licence.
#[tauri::command]
fn secure_get(state: tauri::State<'_, AppState>, key: String) -> CmdResult<Option<String>> {
    let value = state.web_secrets.get(&key).map_err(storage_error)?;
    Ok(value.and_then(|v| String::from_utf8(v).ok()))
}

#[tauri::command]
fn secure_set(state: tauri::State<'_, AppState>, key: String, value: String) -> CmdResult<()> {
    state
        .web_secrets
        .set(&key, value.as_bytes())
        .map_err(storage_error)
}

#[tauri::command]
fn secure_remove(state: tauri::State<'_, AppState>, key: String) -> CmdResult<()> {
    state.web_secrets.remove(&key).map_err(storage_error)
}

/// Base locale chiffrée ; sa clé (aléatoire, 32 octets) est dans le coffre Windows.
fn open_database(secrets: &dyn SecretStore, dir: &std::path::Path) -> Result<LocalDb, String> {
    const DB_KEY: &str = "database-key";
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let key = match secrets.get(DB_KEY)? {
        Some(key) if key.len() == 32 => key,
        _ => {
            let mut key = vec![0u8; 32];
            getrandom_fill(&mut key);
            secrets.set(DB_KEY, &key)?;
            key
        }
    };
    let path = dir.join("tanzen.db");
    match LocalDb::open(&path, &key) {
        Ok(db) => Ok(db),
        // Clé perdue (Windows réinstallé…) : la base illisible est mise de côté, pas effacée.
        Err(tanzen_core::localdb::DbError::Unreadable) => {
            let aside = dir.join(format!("tanzen.unreadable-{}.db", now()));
            std::fs::rename(&path, &aside).map_err(|e| e.to_string())?;
            LocalDb::open(&path, &key).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn getrandom_fill(buf: &mut [u8]) {
    use tanzen_core::rand_core::RngCore;
    tanzen_core::rand_core::OsRng.fill_bytes(buf);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(updater::UpdateState::default())
        .setup(|app| {
            // Updater et relance : uniquement dans les builds de release (config injectée par la CI).
            if updater::enabled(app.handle()) {
                app.handle()
                    .plugin(tauri_plugin_updater::Builder::new().build())?;
            }
            let dir = app.path().app_data_dir()?;
            let keys = TrustedKeys::parse(LICENSE_KEYS)
                .map_err(|e| format!("TANZEN_LICENSE_KEYS invalide : {e}"))?;
            let fingerprint = tanzen_core::fingerprint::machine_fingerprint()?;
            let secrets: Arc<dyn SecretStore> =
                Arc::new(VaultStore::new(LICENSE_SERVICE, dir.clone()));
            let db = open_database(secrets.as_ref(), &dir);
            let licensing =
                Licensing::new(secrets, dir.join("license-state.json"), keys, fingerprint);
            app.manage(AppState {
                licensing,
                web_secrets: VaultStore::new(WEB_SERVICE, dir),
                api: Api::new(API_BASE_URL, &format!("TanzenDesktop/{APP_VERSION}")),
                db,
                sync_lock: tokio::sync::Mutex::new(()),
            });
            store::spawn_background(app.handle().clone());
            updater::spawn_background(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            license_status,
            activation_code,
            install_license,
            renewal_code,
            activate_online,
            refresh_online,
            secure_get,
            secure_set,
            secure_remove,
            store::store_hydrate,
            store::store_commit,
            store::sync_now,
            store::sync_status,
            store::list_rejections,
            store::discard_rejection,
            updater::update_status,
            updater::update_check,
            updater::update_install,
        ])
        .run(tauri::generate_context!())
        .expect("erreur au lancement de Tanzen Desktop");
}
