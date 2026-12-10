//! Mises à jour automatiques (plugin updater de Tauri).
//!
//! Le code reste privé : les installeurs et le manifeste `latest.json`, signé avec la clé
//! de l'updater, sont publiés dans le dépôt public `Tanzen-desktop-releases`. L'updater
//! n'est actif que dans les builds de release, dont la configuration (`plugins.updater`)
//! est injectée par la CI : un build de développement ne cherche jamais de mise à jour.
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_updater::UpdaterExt;

use crate::{CmdResult, CommandError};

/// Délai entre deux vérifications (la première a lieu peu après le lancement).
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(20);

/// Événement émis quand une nouvelle version est disponible.
pub const UPDATE_EVENT: &str = "tanzen://update-available";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub version: String,
    pub notes: Option<String>,
    pub date: Option<String>,
}

/// Dernière mise à jour trouvée (gardée pour l'interface, qui peut s'ouvrir après l'événement).
#[derive(Default)]
pub struct UpdateState(Mutex<Option<UpdateInfo>>);

/// Vrai si la configuration du build déclare l'updater.
pub fn enabled<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.config().plugins.0.contains_key("updater")
}

fn error(code: &str, e: impl std::fmt::Display) -> CommandError {
    CommandError {
        code: code.into(),
        message: e.to_string(),
        status: 0,
    }
}

async fn check<R: Runtime>(app: &AppHandle<R>) -> CmdResult<Option<UpdateInfo>> {
    if !enabled(app) {
        return Ok(None);
    }
    let updater = app.updater().map_err(|e| error("UPDATER_UNAVAILABLE", e))?;
    let found = updater
        .check()
        .await
        .map_err(|e| error("UPDATE_CHECK_FAILED", e))?;
    let info = found.map(|u| UpdateInfo {
        current_version: u.current_version.clone(),
        version: u.version.clone(),
        notes: u.body.clone(),
        date: u.date.map(|d| d.to_string()),
    });
    *app.state::<UpdateState>().0.lock().unwrap() = info.clone();
    Ok(info)
}

/// Vérifie au lancement puis toutes les 6 heures ; prévient l'interface si une version arrive.
pub fn spawn_background<R: Runtime>(app: AppHandle<R>) {
    if !enabled(&app) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_AFTER).await;
        loop {
            // Hors ligne ou dépôt injoignable : on réessaiera au prochain tour.
            if let Ok(Some(info)) = check(&app).await {
                let _ = app.emit(UPDATE_EVENT, &info);
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// Mise à jour connue (sans requête réseau) : `None` si l'app est à jour ou l'updater inactif.
#[tauri::command]
pub fn update_status(state: tauri::State<'_, UpdateState>) -> Option<UpdateInfo> {
    state.0.lock().unwrap().clone()
}

/// Vérifie maintenant (bouton « Rechercher une mise à jour »).
#[tauri::command]
pub async fn update_check(app: AppHandle) -> CmdResult<Option<UpdateInfo>> {
    check(&app).await
}

/// Télécharge, vérifie la signature, installe puis relance l'application.
/// Les données sont déjà dans la base locale : rien n'est perdu au redémarrage, et les
/// opérations non synchronisées restent dans le journal.
#[tauri::command]
pub async fn update_install(app: AppHandle) -> CmdResult<()> {
    if !enabled(&app) {
        return Err(error(
            "UPDATER_DISABLED",
            "Mises à jour non configurées dans ce build.",
        ));
    }
    let update = app
        .updater()
        .map_err(|e| error("UPDATER_UNAVAILABLE", e))?
        .check()
        .await
        .map_err(|e| error("UPDATE_CHECK_FAILED", e))?
        .ok_or_else(|| error("UPDATE_NONE", "Aucune mise à jour disponible."))?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| error("UPDATE_INSTALL_FAILED", e))?;
    app.restart();
}
