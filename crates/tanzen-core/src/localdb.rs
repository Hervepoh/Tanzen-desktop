//! Base locale chiffrée (SQLCipher, AES-256) : dernier état serveur + opérations en attente.
//!
//! Schéma générique, indépendant des collections de l'API :
//! - `records` (collection, clé, ordre, JSON) : ce que l'interface affiche ;
//! - `journal` : une entrée par unité de travail saisie sur le poste (changements, intention,
//!   statut `pending` → `applied` | `rejected` → `discarded`) ;
//! - `meta` : organisation, curseur de synchro, clés des collections, horodatages.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("base locale illisible (clé incorrecte ou fichier abîmé)")]
    Unreadable,
    #[error("base locale : {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("base locale : {0}")]
    Json(#[from] serde_json::Error),
}

type Result<T> = std::result::Result<T, DbError>;

/// Changement d'enregistrement : format de `store/commit`, plus la clé de l'enregistrement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub collection: String,
    pub op: Op,
    pub key: String,
    /// Enregistrement complet pour `upsert` ; ignoré (ou `null`) pour `delete`.
    #[serde(default)]
    pub record: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Upsert,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub seq: i64,
    pub op_id: String,
    pub user_id: Option<String>,
    pub created_at: String,
    pub changes: Vec<Change>,
    pub command: Option<Value>,
    pub status: String,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub pending: i64,
    pub rejected: i64,
}

pub struct LocalDb {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS records (
  collection TEXT NOT NULL,
  key TEXT NOT NULL,
  ord INTEGER NOT NULL,
  json TEXT NOT NULL,
  PRIMARY KEY (collection, key)
);
CREATE INDEX IF NOT EXISTS records_by_order ON records (collection, ord);
CREATE TABLE IF NOT EXISTS journal (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  op_id TEXT NOT NULL UNIQUE,
  user_id TEXT,
  created_at TEXT NOT NULL,
  changes TEXT NOT NULL,
  command TEXT,
  status TEXT NOT NULL,
  error_code TEXT,
  error_message TEXT,
  resolved_at TEXT,
  resolution TEXT
);
CREATE INDEX IF NOT EXISTS journal_by_status ON journal (status, seq);
";

impl LocalDb {
    /// Ouvre (ou crée) la base chiffrée avec une clé brute de 32 octets.
    pub fn open(path: &Path, key: &[u8]) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn, key)
    }

    #[doc(hidden)]
    pub fn open_in_memory(key: &[u8]) -> Result<Self> {
        Self::init(Connection::open_in_memory()?, key)
    }

    fn init(conn: Connection, key: &[u8]) -> Result<Self> {
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex::encode(key)))?;
        // Une clé fausse n'échoue qu'à la première lecture.
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(|_| DbError::Unreadable)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(LocalDb {
            conn: Mutex::new(conn),
        })
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT v FROM meta WHERE k = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO meta (k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            params![key, value],
        )?;
        Ok(())
    }

    /// Toutes les collections, dans l'ordre du serveur (puis des créations locales).
    pub fn hydrate(&self) -> Result<BTreeMap<String, Vec<Value>>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT collection, json FROM records ORDER BY collection, ord")?;
        let mut out: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (collection, json) = row?;
            out.entry(collection)
                .or_default()
                .push(serde_json::from_str(&json)?);
        }
        Ok(out)
    }

    pub fn record(&self, collection: &str, key: &str) -> Result<Option<Value>> {
        let conn = self.conn.lock().unwrap();
        let json: Option<String> = conn
            .query_row(
                "SELECT json FROM records WHERE collection = ?1 AND key = ?2",
                params![collection, key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json.map(|j| serde_json::from_str(&j)).transpose()?)
    }

    /// Synchro complète : remplace l'état serveur, puis réapplique les opérations en attente.
    pub fn replace_all(
        &self,
        collections: &BTreeMap<String, Vec<(String, Value)>>,
        meta: &[(&str, String)],
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM records", [])?;
        {
            let mut insert = tx.prepare("INSERT OR REPLACE INTO records (collection, key, ord, json) VALUES (?1, ?2, ?3, ?4)")?;
            for (collection, rows) in collections {
                for (ord, (key, record)) in rows.iter().enumerate() {
                    insert.execute(params![
                        collection,
                        key,
                        ord as i64,
                        serde_json::to_string(record)?
                    ])?;
                }
            }
        }
        for (k, v) in meta {
            tx.execute("INSERT INTO meta (k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v", params![k, v])?;
        }
        Self::reapply_pending(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Changements venus du serveur (synchro incrémentale, ou issue d'une opération appliquée),
    /// puis réapplication des opérations encore en attente par-dessus.
    pub fn apply_server_changes(&self, changes: &[Change], meta: &[(&str, String)]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for change in changes {
            Self::write(&tx, change)?;
        }
        for (k, v) in meta {
            tx.execute("INSERT INTO meta (k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v", params![k, v])?;
        }
        Self::reapply_pending(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Unité de travail saisie hors ligne : données et entrée de journal dans UNE transaction.
    pub fn commit_local(
        &self,
        op_id: &str,
        user_id: Option<&str>,
        created_at: &str,
        changes: &[Change],
        command: Option<&Value>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for change in changes {
            Self::write(&tx, change)?;
        }
        tx.execute(
            "INSERT INTO journal (op_id, user_id, created_at, changes, command, status) VALUES (?1, ?2, ?3, ?4, ?5, 'pending')",
            params![op_id, user_id, created_at, serde_json::to_string(changes)?, command.map(serde_json::to_string).transpose()?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn pending(&self, limit: usize) -> Result<Vec<JournalEntry>> {
        self.entries(
            "WHERE status = 'pending' ORDER BY seq LIMIT ?1",
            limit as i64,
        )
    }

    pub fn rejected(&self) -> Result<Vec<JournalEntry>> {
        self.entries("WHERE status = 'rejected' ORDER BY seq LIMIT ?1", i64::MAX)
    }

    fn entries(&self, clause: &str, limit: i64) -> Result<Vec<JournalEntry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT seq, op_id, user_id, created_at, changes, command, status, error_code, error_message FROM journal {clause}"
        ))?;
        let rows = stmt.query_map([limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;
        let mut out = vec![];
        for row in rows {
            let (
                seq,
                op_id,
                user_id,
                created_at,
                changes,
                command,
                status,
                error_code,
                error_message,
            ) = row?;
            out.push(JournalEntry {
                seq,
                op_id,
                user_id,
                created_at,
                changes: serde_json::from_str(&changes)?,
                command: command.map(|c| serde_json::from_str(&c)).transpose()?,
                status,
                error_code,
                error_message,
            });
        }
        Ok(out)
    }

    pub fn mark_applied(&self, op_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE journal SET status = 'applied', error_code = NULL, error_message = NULL WHERE op_id = ?1", [op_id])?;
        Ok(())
    }

    pub fn mark_rejected(&self, op_id: &str, code: &str, message: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE journal SET status = 'rejected', error_code = ?2, error_message = ?3 WHERE op_id = ?1", params![op_id, code, message])?;
        Ok(())
    }

    /// Rejet abandonné par l'utilisateur, avec son motif (gardé pour l'historique).
    pub fn discard(&self, op_id: &str, reason: &str, at: &str) -> Result<bool> {
        let n = self.conn.lock().unwrap().execute(
            "UPDATE journal SET status = 'discarded', resolution = ?2, resolved_at = ?3 WHERE op_id = ?1 AND status = 'rejected'",
            params![op_id, reason, at],
        )?;
        Ok(n == 1)
    }

    pub fn counts(&self) -> Result<Counts> {
        let conn = self.conn.lock().unwrap();
        let count = |status: &str| {
            conn.query_row(
                "SELECT count(*) FROM journal WHERE status = ?1",
                [status],
                |r| r.get::<_, i64>(0),
            )
        };
        Ok(Counts {
            pending: count("pending")?,
            rejected: count("rejected")?,
        })
    }

    /// Efface toutes les données (changement d'organisation sur le poste). Le journal en attente
    /// doit avoir été traité avant : l'appelant le vérifie.
    pub fn wipe(&self) -> Result<()> {
        self.conn
            .lock()
            .unwrap()
            .execute_batch("DELETE FROM records; DELETE FROM journal; DELETE FROM meta;")?;
        Ok(())
    }

    fn write(tx: &Transaction<'_>, change: &Change) -> Result<()> {
        match change.op {
            Op::Delete => {
                tx.execute(
                    "DELETE FROM records WHERE collection = ?1 AND key = ?2",
                    params![change.collection, change.key],
                )?;
            }
            Op::Upsert => {
                let json = serde_json::to_string(&change.record)?;
                let updated = tx.execute(
                    "UPDATE records SET json = ?3 WHERE collection = ?1 AND key = ?2",
                    params![change.collection, change.key, json],
                )?;
                if updated == 0 {
                    tx.execute(
                        "INSERT INTO records (collection, key, ord, json) VALUES (?1, ?2, (SELECT coalesce(max(ord), -1) + 1 FROM records WHERE collection = ?1), ?3)",
                        params![change.collection, change.key, json],
                    )?;
                }
            }
        }
        Ok(())
    }

    fn reapply_pending(tx: &Transaction<'_>) -> Result<()> {
        let pending: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT changes FROM journal WHERE status = 'pending' ORDER BY seq")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        for changes in pending {
            for change in serde_json::from_str::<Vec<Change>>(&changes)? {
                Self::write(tx, &change)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn up(collection: &str, key: &str, record: Value) -> Change {
        Change {
            collection: collection.into(),
            op: Op::Upsert,
            key: key.into(),
            record,
        }
    }

    #[test]
    fn encrypted_file_needs_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tanzen.db");
        {
            let db = LocalDb::open(&path, &[1u8; 32]).unwrap();
            db.set_meta("tenantId", "T-001").unwrap();
        }
        assert!(matches!(
            LocalDb::open(&path, &[2u8; 32]),
            Err(DbError::Unreadable)
        ));
        let bytes = std::fs::read(&path).unwrap();
        assert!(
            !bytes.windows(5).any(|w| w == b"T-001"),
            "rien en clair dans le fichier"
        );
        assert_eq!(
            LocalDb::open(&path, &[1u8; 32])
                .unwrap()
                .meta("tenantId")
                .unwrap()
                .as_deref(),
            Some("T-001")
        );
    }

    #[test]
    fn pending_operations_survive_server_refreshes() {
        let db = LocalDb::open_in_memory(&[3u8; 32]).unwrap();
        let mut server = BTreeMap::new();
        server.insert(
            "members".to_string(),
            vec![
                ("M-1".to_string(), json!({"id": "M-1", "name": "Awa"})),
                ("M-2".to_string(), json!({"id": "M-2", "name": "Ali"})),
            ],
        );
        db.replace_all(&server, &[("cursor", "10".into())]).unwrap();

        db.commit_local(
            "op-1",
            Some("U-1"),
            "2026-12-10T08:00:00Z",
            &[up(
                "members",
                "M-1",
                json!({"id": "M-1", "name": "Awa Diop"}),
            )],
            Some(&json!({"service": "organizationService"})),
        )
        .unwrap();
        assert_eq!(
            db.counts().unwrap(),
            Counts {
                pending: 1,
                rejected: 0
            }
        );

        // Le serveur change M-1 et M-2 : la saisie locale en attente reste visible sur M-1.
        db.apply_server_changes(
            &[
                up(
                    "members",
                    "M-1",
                    json!({"id": "M-1", "name": "Awa (serveur)"}),
                ),
                up("members", "M-2", json!({"id": "M-2", "name": "Ali B."})),
            ],
            &[("cursor", "12".into())],
        )
        .unwrap();
        assert_eq!(
            db.record("members", "M-1").unwrap().unwrap()["name"],
            "Awa Diop"
        );
        assert_eq!(
            db.record("members", "M-2").unwrap().unwrap()["name"],
            "Ali B."
        );
        assert_eq!(db.meta("cursor").unwrap().as_deref(), Some("12"));

        // Synchro complète : idem, et l'ordre du serveur est gardé.
        db.replace_all(&server, &[]).unwrap();
        let all = db.hydrate().unwrap();
        assert_eq!(
            all["members"]
                .iter()
                .map(|m| m["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["Awa Diop", "Ali"]
        );

        db.mark_rejected("op-1", "VALIDATION_ERROR", "Refusé")
            .unwrap();
        assert_eq!(
            db.counts().unwrap(),
            Counts {
                pending: 0,
                rejected: 1
            }
        );
        assert_eq!(
            db.rejected().unwrap()[0].error_code.as_deref(),
            Some("VALIDATION_ERROR")
        );
        assert!(
            db.discard("op-1", "Saisie en double", "2026-12-10T09:00:00Z")
                .unwrap()
        );
        assert_eq!(
            db.counts().unwrap(),
            Counts {
                pending: 0,
                rejected: 0
            }
        );
        db.replace_all(&server, &[]).unwrap();
        assert_eq!(
            db.record("members", "M-1").unwrap().unwrap()["name"],
            "Awa",
            "une opération abandonnée n'est plus réappliquée"
        );
    }

    #[test]
    fn deletes_and_new_records() {
        let db = LocalDb::open_in_memory(&[4u8; 32]).unwrap();
        db.commit_local(
            "op-a",
            None,
            "t",
            &[
                up("transactions", "TR-9", json!({"id": "TR-9"})),
                Change {
                    collection: "transactions".into(),
                    op: Op::Delete,
                    key: "TR-1".into(),
                    record: Value::Null,
                },
            ],
            None,
        )
        .unwrap();
        assert_eq!(db.hydrate().unwrap()["transactions"].len(), 1);
        assert_eq!(db.pending(10).unwrap()[0].changes.len(), 2);
        db.mark_applied("op-a").unwrap();
        assert!(db.pending(10).unwrap().is_empty());
    }
}
