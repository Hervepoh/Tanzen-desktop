//! Synchro hors ligne : enregistrement des unités de travail et échanges avec l'API.
//!
//! L'état local est toujours « dernier état serveur + opérations en attente ». En ligne, une
//! unité de travail est envoyée tout de suite (`sync/push`, avec un identifiant d'opération :
//! un renvoi après coupure n'est jamais appliqué deux fois) et l'interface reçoit les
//! enregistrements canoniques, comme sur le web. Sans réseau, elle est écrite dans la base
//! locale avec son entrée de journal, si toutes ses collections font partie du périmètre
//! hors ligne ; sinon elle est refusée (« Nécessite une connexion »).
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::localdb::{Change, DbError, LocalDb, Op};

/// Périmètre hors ligne de la première version : saisies à faible risque de conflit.
/// Le reste (approbations, clôtures, décaissements, réglages, accès) attend le réseau.
pub const OFFLINE_COLLECTIONS: &[&str] = &[
    // Caisse et tontines : transactions, cotisations, remboursements réalisés.
    "transactions",
    "contributions",
    "tontineContributions",
    "repayments",
    // Réunions : présences, comptes rendus, bulletins de vote, quorum constaté.
    "attendances",
    "meetings",
    "memberVotes",
    "quorumSnapshots",
    // Fiches membres et demandes de prêt.
    "members",
    "applications",
    "guarantors",
    // Traces écrites avec les saisies.
    "auditEvents",
    "notifications",
];

/// Une synchro complète au moins une fois par jour : rattrape les écritures faites hors du
/// store (utilisateurs, rôles, espace membre), absentes du flux incrémental.
pub const FULL_SYNC_EVERY: i64 = 24 * 3600;
pub const PUSH_BATCH: usize = 50;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RemoteError {
    #[error("serveur injoignable : {0}")]
    Network(String),
    #[error("{message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Remote(#[from] RemoteError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("Nécessite une connexion : cette opération n'est pas encore possible hors ligne.")]
    OnlineRequired,
    #[error("Cette base appartient à une autre organisation et contient des saisies non envoyées.")]
    TenantMismatch,
    #[error("Aucune donnée sur ce poste : connectez-le une première fois à Internet.")]
    NoLocalData,
}

impl SyncError {
    pub fn code(&self) -> String {
        match self {
            SyncError::Remote(RemoteError::Network(_)) => "NETWORK_ERROR".into(),
            SyncError::Remote(RemoteError::Api { code, .. }) => code.clone(),
            SyncError::Db(_) => "LOCAL_DATABASE_ERROR".into(),
            SyncError::OnlineRequired => "ONLINE_REQUIRED".into(),
            SyncError::TenantMismatch => "TENANT_MISMATCH".into(),
            SyncError::NoLocalData => "OFFLINE_NO_DATA".into(),
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            SyncError::Remote(RemoteError::Api { status, .. }) => *status,
            _ => 0,
        }
    }
}

/// Changement tel que l'API le reçoit (`store/commit`, `sync/push`).
#[derive(Debug, Clone, Serialize)]
pub struct WireChange<'a> {
    pub collection: &'a str,
    pub op: Op,
    pub record: &'a Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushOp<'a> {
    pub op_id: &'a str,
    pub created_at: &'a str,
    pub changes: Vec<WireChange<'a>>,
}

impl<'a> PushOp<'a> {
    pub fn new(op_id: &'a str, created_at: &'a str, changes: &'a [Change]) -> Self {
        PushOp {
            op_id,
            created_at,
            changes: changes
                .iter()
                .map(|c| WireChange {
                    collection: &c.collection,
                    op: c.op,
                    record: &c.record,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiErrorBody {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushResult {
    pub op_id: String,
    /// `applied`, `rejected` ou `duplicate` (issue d'origine dans `outcome`).
    pub status: String,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub applied: Option<Vec<Change>>,
    #[serde(default)]
    pub error: Option<ApiErrorBody>,
}

impl PushResult {
    fn applied(&self) -> bool {
        self.status == "applied"
            || (self.status == "duplicate" && self.outcome.as_deref() == Some("applied"))
    }
}

#[derive(Debug, Clone)]
pub struct FullSnapshot {
    pub tenant_id: String,
    pub cursor: i64,
    pub collections: BTreeMap<String, Vec<Value>>,
    /// Champs de clé de chaque collection (`GET store/schema`).
    pub key_fields: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Feed {
    pub cursor: i64,
    pub full: bool,
    pub more: bool,
    pub changes: Vec<Change>,
}

/// Ce que la synchro attend de l'API (implémenté en HTTP par l'application, simulé en test).
#[allow(async_fn_in_trait)]
pub trait Server {
    async fn full(&self) -> Result<FullSnapshot, RemoteError>;
    async fn changes(&self, since: i64) -> Result<Feed, RemoteError>;
    async fn push(
        &self,
        device_id: &str,
        ops: &[PushOp<'_>],
    ) -> Result<Vec<PushResult>, RemoteError>;
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub pushed: usize,
    pub rejected: usize,
    pub full: bool,
    pub pulled: usize,
}

/// Clé d'un enregistrement : même calcul que `recordKey` (web) et `keyOf` (API).
pub fn record_key(fields: &[String], record: &Value) -> String {
    fields
        .iter()
        .map(|f| match record.get(f) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\u{241F}")
}

pub struct Sync<'a> {
    pub db: &'a LocalDb,
    pub device_id: &'a str,
    pub tenant_id: &'a str,
}

impl Sync<'_> {
    /// Unité de travail venue de l'interface. `server` vaut `None` sans jeton de session.
    pub async fn commit<S: Server>(
        &self,
        server: Option<&S>,
        op_id: &str,
        user_id: Option<&str>,
        now_iso: &str,
        changes: &[Change],
        command: Option<&Value>,
    ) -> Result<Vec<Change>, SyncError> {
        self.check_tenant()?;
        if let Some(server) = server {
            match self.push_pending(server).await {
                Ok(_) => match server
                    .push(self.device_id, &[PushOp::new(op_id, now_iso, changes)])
                    .await
                {
                    Ok(results) => return self.online_outcome(op_id, results),
                    Err(RemoteError::Network(_)) => {}
                    Err(e) => return Err(e.into()),
                },
                Err(SyncError::Remote(RemoteError::Network(_))) => {}
                Err(e) => return Err(e),
            }
        }
        // Hors ligne.
        if changes
            .iter()
            .any(|c| !OFFLINE_COLLECTIONS.contains(&c.collection.as_str()))
        {
            return Err(SyncError::OnlineRequired);
        }
        if self.db.meta("tenantId")?.is_none() {
            return Err(SyncError::NoLocalData);
        }
        self.db
            .commit_local(op_id, user_id, now_iso, changes, command)?;
        Ok(changes
            .iter()
            .map(|c| Change {
                record: if c.op == Op::Delete {
                    Value::Null
                } else {
                    c.record.clone()
                },
                ..c.clone()
            })
            .collect())
    }

    fn online_outcome(
        &self,
        op_id: &str,
        results: Vec<PushResult>,
    ) -> Result<Vec<Change>, SyncError> {
        let result = results
            .into_iter()
            .find(|r| r.op_id == op_id)
            .ok_or_else(|| RemoteError::Api {
                status: 502,
                code: "BAD_RESPONSE".into(),
                message: "Réponse incomplète du serveur.".into(),
            })?;
        if result.applied() {
            let applied = result.applied.unwrap_or_default();
            self.db.apply_server_changes(&applied, &[])?;
            return Ok(applied);
        }
        let error = result.error.unwrap_or(ApiErrorBody {
            code: "REJECTED".into(),
            message: "Opération refusée par le serveur.".into(),
        });
        Err(RemoteError::Api {
            status: 422,
            code: error.code,
            message: error.message,
        }
        .into())
    }

    /// Envoie le journal en attente, par lots, dans l'ordre de saisie. Rend (envoyées, refusées).
    pub async fn push_pending<S: Server>(&self, server: &S) -> Result<(usize, usize), SyncError> {
        let (mut pushed, mut rejected) = (0, 0);
        loop {
            let batch = self.db.pending(PUSH_BATCH)?;
            if batch.is_empty() {
                return Ok((pushed, rejected));
            }
            let ops: Vec<PushOp<'_>> = batch
                .iter()
                .map(|e| PushOp::new(&e.op_id, &e.created_at, &e.changes))
                .collect();
            let results = server.push(self.device_id, &ops).await?;
            let mut progressed = false;
            for result in results {
                if !batch.iter().any(|e| e.op_id == result.op_id) {
                    continue;
                }
                progressed = true;
                if result.applied() {
                    // Statut d'abord : la réapplication des opérations en attente ne doit pas
                    // recouvrir la version canonique.
                    self.db.mark_applied(&result.op_id)?;
                    self.db
                        .apply_server_changes(&result.applied.unwrap_or_default(), &[])?;
                    pushed += 1;
                } else {
                    let error = result.error.unwrap_or(ApiErrorBody {
                        code: "REJECTED".into(),
                        message: "Opération refusée par le serveur.".into(),
                    });
                    self.db
                        .mark_rejected(&result.op_id, &error.code, &error.message)?;
                    rejected += 1;
                }
            }
            if !progressed {
                return Err(RemoteError::Api {
                    status: 502,
                    code: "BAD_RESPONSE".into(),
                    message: "Le serveur n'a traité aucune opération.".into(),
                }
                .into());
            }
        }
    }

    /// Synchro complète du poste : envoi du journal, puis rattrapage de l'état serveur.
    pub async fn run<S: Server>(&self, server: &S, now: i64) -> Result<SyncReport, SyncError> {
        if self
            .db
            .meta("tenantId")?
            .is_some_and(|t| t != self.tenant_id)
        {
            if self.db.counts()?.pending > 0 {
                return Err(SyncError::TenantMismatch);
            }
            self.db.wipe()?;
        }
        let (pushed, rejected) = if self.db.meta("tenantId")?.is_some() {
            self.push_pending(server).await?
        } else {
            (0, 0)
        };
        let cursor = self.db.meta("cursor")?.and_then(|c| c.parse::<i64>().ok());
        let last_full = self
            .db
            .meta("lastFullSync")?
            .and_then(|c| c.parse::<i64>().ok())
            .unwrap_or(0);
        let mut report = SyncReport {
            pushed,
            rejected,
            ..Default::default()
        };

        // Un refus laisse en local des écritures que le serveur n'a pas : on repart de son état.
        let mut full = rejected > 0 || cursor.is_none() || now - last_full >= FULL_SYNC_EVERY;
        if let (false, Some(mut since)) = (full, cursor) {
            loop {
                let feed = server.changes(since).await?;
                if feed.full {
                    full = true;
                    break;
                }
                report.pulled += feed.changes.len();
                since = feed.cursor;
                self.db
                    .apply_server_changes(&feed.changes, &[("cursor", since.to_string())])?;
                if !feed.more {
                    break;
                }
            }
        }
        if full {
            let snapshot = server.full().await?;
            if snapshot.tenant_id != self.tenant_id {
                return Err(SyncError::TenantMismatch);
            }
            let mut collections = BTreeMap::new();
            for (name, rows) in snapshot.collections {
                let fields = snapshot
                    .key_fields
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| vec!["id".into()]);
                report.pulled += rows.len();
                collections.insert(
                    name,
                    rows.into_iter()
                        .map(|r| (record_key(&fields, &r), r))
                        .collect::<Vec<_>>(),
                );
            }
            self.db.replace_all(
                &collections,
                &[
                    ("tenantId", snapshot.tenant_id.clone()),
                    ("cursor", snapshot.cursor.to_string()),
                    ("lastFullSync", now.to_string()),
                ],
            )?;
            report.full = true;
        }
        self.db.set_meta("lastSync", &now.to_string())?;
        Ok(report)
    }

    fn check_tenant(&self) -> Result<(), SyncError> {
        match self.db.meta("tenantId")? {
            Some(t) if t != self.tenant_id => Err(SyncError::TenantMismatch),
            _ => Ok(()),
        }
    }
}

/// Heure UTC au format RFC 3339 (`2026-12-10T08:00:00Z`), sans dépendance de date.
pub fn rfc3339(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Algorithme « civil from days » (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Identifiant d'opération : UUID v7 (ordonné dans le temps).
pub fn new_op_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dates_and_keys() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_765_324_800 + 3_661), "2025-12-10T01:01:01Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        let fields = vec!["meetingId".to_string(), "memberId".to_string()];
        assert_eq!(
            record_key(
                &fields,
                &serde_json::json!({"meetingId": "MT-1", "memberId": 7})
            ),
            "MT-1\u{241F}7"
        );
        assert_eq!(record_key(&["id".into()], &serde_json::json!({})), "");
        assert_eq!(new_op_id().len(), 36);
    }
}
