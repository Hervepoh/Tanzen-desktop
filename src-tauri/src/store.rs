//! Store de l'interface en mode desktop : base locale chiffrée, journal, synchro avec l'API.
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tanzen_core::localdb::{Change, LocalDb};
use tanzen_core::sync::{self, Sync, SyncError, SyncReport};
use tanzen_core::{LicenseStatus, Mode};
use tauri::{AppHandle, Emitter, Manager};

use crate::api::HttpServer;
use crate::{AppState, CmdResult, CommandError, now};

/// Jeton de session de l'interface (`src/services/http-client.ts`, `TOKEN_KEY`).
const WEB_TOKEN_KEY: &str = "tanzen.token";
/// Événement émis quand la synchro a modifié les données locales : l'interface se recharge.
pub const STORE_CHANGED: &str = "tanzen://store-changed";
const SYNC_INTERVAL: Duration = Duration::from_secs(5 * 60);

impl From<SyncError> for CommandError {
    fn from(e: SyncError) -> Self {
        CommandError {
            code: e.code(),
            message: e.to_string(),
            status: e.status(),
        }
    }
}

fn bearer(state: &AppState) -> Option<String> {
    use tanzen_core::SecretStore;
    state
        .web_secrets
        .get(WEB_TOKEN_KEY)
        .ok()
        .flatten()
        .and_then(|v| String::from_utf8(v).ok())
        .filter(|t| !t.is_empty())
}

fn db(state: &AppState) -> CmdResult<&LocalDb> {
    state.db.as_ref().map_err(|message| CommandError {
        code: "LOCAL_DATABASE_ERROR".into(),
        message: message.clone(),
        status: 0,
    })
}

/// Poste activé : identifiant du poste et de l'organisation de la licence.
fn licensed(status: &LicenseStatus) -> CmdResult<(String, String)> {
    match (status.mode, &status.device_id, &status.tenant_id) {
        (Mode::NotActivated, _, _) | (_, None, _) | (_, _, None) => Err(CommandError {
            code: "NOT_ACTIVATED".into(),
            message: "Ce poste n'est pas encore activé.".into(),
            status: 0,
        }),
        (_, Some(device), Some(tenant)) => Ok((device.clone(), tenant.clone())),
    }
}

fn read_only_message(status: &LicenseStatus) -> String {
    use tanzen_core::ReadOnlyReason::*;
    match status.reason {
        Some(OfflineTooLong) => "Lecture seule : la licence du poste n'a pas été renouvelée à temps. Connectez-le à Internet.",
        Some(SubscriptionEnded) => "Lecture seule : l'abonnement de l'organisation est échu.",
        Some(ClockRollback) => "Lecture seule : l'horloge de Windows est revenue en arrière. Corrigez la date et l'heure.",
        Some(Integrity) => "Lecture seule : les fichiers de licence ont été modifiés. Renouvelez la licence.",
        Some(Deactivated) => "Lecture seule : ce poste a été désactivé par votre organisation.",
        None => "Lecture seule.",
    }
    .into()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    pending: i64,
    rejected: i64,
    last_sync: Option<i64>,
    signed_in: bool,
    license: LicenseStatus,
}

fn sync_state(state: &AppState) -> CmdResult<SyncState> {
    let db = db(state)?;
    let counts = db.counts().map_err(SyncError::Db)?;
    Ok(SyncState {
        pending: counts.pending,
        rejected: counts.rejected,
        last_sync: db
            .meta("lastSync")
            .map_err(SyncError::Db)?
            .and_then(|v| v.parse().ok()),
        signed_in: bearer(state).is_some(),
        license: state.licensing.status(now())?,
    })
}

async fn run_sync(app: &AppHandle) -> CmdResult<SyncReport> {
    let state = app.state::<AppState>();
    let (device, tenant) = licensed(&state.licensing.status(now())?)?;
    let token = bearer(&state).ok_or(CommandError {
        code: "UNAUTHENTICATED".into(),
        message: "Connectez-vous pour synchroniser.".into(),
        status: 401,
    })?;
    let _guard = state.sync_lock.lock().await;
    let server = HttpServer {
        api: &state.api,
        bearer: token,
    };
    let report = Sync {
        db: db(&state)?,
        device_id: &device,
        tenant_id: &tenant,
    }
    .run(&server, now())
    .await?;
    if report.pushed + report.rejected + report.pulled > 0 {
        let _ = app.emit(STORE_CHANGED, &report);
    }
    Ok(report)
}

/// Collections pour l'interface : base locale, rafraîchie d'abord si le réseau le permet.
#[tauri::command]
pub async fn store_hydrate(app: AppHandle) -> CmdResult<Value> {
    match run_sync(&app).await {
        Ok(_) => {}
        Err(e) if e.code == "NETWORK_ERROR" || e.code == "UNAUTHENTICATED" => {}
        Err(e) => return Err(e),
    }
    let state = app.state::<AppState>();
    let db = db(&state)?;
    if db.meta("tenantId").map_err(SyncError::Db)?.is_none() {
        return Err(SyncError::NoLocalData.into());
    }
    Ok(json!({ "collections": db.hydrate().map_err(SyncError::Db)? }))
}

#[derive(Deserialize)]
pub struct CommitInput {
    changes: Vec<Change>,
    command: Option<Value>,
    #[serde(rename = "userId")]
    user_id: Option<String>,
}

/// Unité de travail de l'interface : envoyée tout de suite en ligne, journalisée hors ligne.
#[tauri::command]
pub async fn store_commit(app: AppHandle, input: CommitInput) -> CmdResult<Value> {
    let state = app.state::<AppState>();
    let license = state.licensing.status(now())?;
    let (device, tenant) = licensed(&license)?;
    if license.mode != Mode::Active {
        return Err(CommandError {
            code: "LICENSE_READ_ONLY".into(),
            message: read_only_message(&license),
            status: 403,
        });
    }
    let token = bearer(&state);
    let _guard = state.sync_lock.lock().await;
    let server = token.map(|bearer| HttpServer {
        api: &state.api,
        bearer,
    });
    let op_id = sync::new_op_id();
    let at = input
        .command
        .as_ref()
        .and_then(|c| c["at"].as_str().map(str::to_string))
        .unwrap_or_else(|| sync::rfc3339(now()));
    let applied = Sync {
        db: db(&state)?,
        device_id: &device,
        tenant_id: &tenant,
    }
    .commit(
        server.as_ref(),
        &op_id,
        input.user_id.as_deref(),
        &at,
        &input.changes,
        input.command.as_ref(),
    )
    .await?;
    Ok(json!({ "applied": applied }))
}

#[tauri::command]
pub async fn sync_now(app: AppHandle) -> CmdResult<Value> {
    let report = run_sync(&app).await?;
    let state = app.state::<AppState>();
    Ok(json!({ "report": report, "state": sync_state(&state)? }))
}

#[tauri::command]
pub fn sync_status(state: tauri::State<'_, AppState>) -> CmdResult<SyncState> {
    sync_state(&state)
}

#[tauri::command]
pub fn list_rejections(state: tauri::State<'_, AppState>) -> CmdResult<Value> {
    Ok(serde_json::to_value(db(&state)?.rejected().map_err(SyncError::Db)?).unwrap_or_default())
}

/// Abandon d'une saisie refusée, avec son motif.
#[tauri::command]
pub fn discard_rejection(
    state: tauri::State<'_, AppState>,
    op_id: String,
    reason: String,
) -> CmdResult<()> {
    if reason.trim().chars().count() < 5 {
        return Err(CommandError {
            code: "VALIDATION_ERROR".into(),
            message: "Motif requis (5 caractères au moins).".into(),
            status: 422,
        });
    }
    if !db(&state)?
        .discard(&op_id, reason.trim(), &sync::rfc3339(now()))
        .map_err(SyncError::Db)?
    {
        return Err(CommandError {
            code: "NOT_FOUND".into(),
            message: "Saisie refusée introuvable.".into(),
            status: 404,
        });
    }
    Ok(())
}

/// Tâche de fond : synchro toutes les 5 minutes et renouvellement de la licence quand il approche.
pub fn spawn_background(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(SYNC_INTERVAL).await;
            let state = app.state::<AppState>();
            if bearer(&state).is_none() {
                continue;
            }
            if state
                .licensing
                .status(now())
                .is_ok_and(|s| s.should_refresh)
            {
                let _ = crate::refresh_license(&state).await;
            }
            let _ = run_sync(&app).await;
        }
    });
}
