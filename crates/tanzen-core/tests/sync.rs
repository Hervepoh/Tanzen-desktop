//! Synchro contre une API simulée : aucune opération perdue ni appliquée deux fois.
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};
use tanzen_core::localdb::{Change, LocalDb, Op};
use tanzen_core::sync::{
    Feed, FullSnapshot, PushOp, PushResult, RemoteError, Server, Sync, SyncError,
};

const DAY: i64 = 86_400;

#[derive(Default)]
struct Fake {
    records: RefCell<BTreeMap<(String, String), Value>>,
    log: RefCell<Vec<(i64, String, String)>>,
    ops: RefCell<HashMap<String, bool>>,
    applied_count: RefCell<usize>,
    offline: RefCell<bool>,
    /// Coupure après application : le serveur applique mais la réponse se perd.
    lose_next_response: RefCell<bool>,
    full_calls: RefCell<usize>,
}

impl Fake {
    fn write(&self, collection: &str, key: &str, record: Option<Value>) {
        let k = (collection.to_string(), key.to_string());
        match record {
            Some(r) => self.records.borrow_mut().insert(k, r),
            None => self.records.borrow_mut().remove(&k),
        };
        let seq = self.log.borrow().len() as i64 + 1;
        self.log
            .borrow_mut()
            .push((seq, collection.into(), key.into()));
    }

    fn net(&self) -> Result<(), RemoteError> {
        if *self.offline.borrow() {
            Err(RemoteError::Network("hors ligne".into()))
        } else {
            Ok(())
        }
    }
}

impl Server for Fake {
    async fn full(&self) -> Result<FullSnapshot, RemoteError> {
        self.net()?;
        *self.full_calls.borrow_mut() += 1;
        let mut collections: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for ((c, _), r) in self.records.borrow().iter() {
            collections.entry(c.clone()).or_default().push(r.clone());
        }
        Ok(FullSnapshot {
            tenant_id: "T-001".into(),
            cursor: self.log.borrow().len() as i64,
            collections,
            key_fields: BTreeMap::new(),
        })
    }

    async fn changes(&self, since: i64) -> Result<Feed, RemoteError> {
        self.net()?;
        let log = self.log.borrow();
        let changes = log
            .iter()
            .filter(|(s, _, _)| *s > since)
            .map(|(_, c, k)| {
                let record = self.records.borrow().get(&(c.clone(), k.clone())).cloned();
                Change {
                    collection: c.clone(),
                    op: if record.is_some() {
                        Op::Upsert
                    } else {
                        Op::Delete
                    },
                    key: k.clone(),
                    record: record.unwrap_or(Value::Null),
                }
            })
            .collect();
        Ok(Feed {
            cursor: log.len() as i64,
            full: false,
            more: false,
            changes,
        })
    }

    async fn push(
        &self,
        _device: &str,
        ops: &[PushOp<'_>],
    ) -> Result<Vec<PushResult>, RemoteError> {
        self.net()?;
        let mut results = vec![];
        for op in ops {
            if let Some(ok) = self.ops.borrow().get(op.op_id).copied() {
                results.push(serde_json::from_value::<PushResult>(json!({"opId": op.op_id, "status": "duplicate", "outcome": if ok {"applied"} else {"rejected"}, "applied": [], "error": {"code": "X", "message": "x"}})).unwrap());
                continue;
            }
            let bad = op.changes.iter().any(|c| {
                c.record
                    .get("amount")
                    .and_then(Value::as_i64)
                    .is_some_and(|a| a < 0)
            });
            self.ops.borrow_mut().insert(op.op_id.to_string(), !bad);
            if bad {
                results.push(serde_json::from_value(json!({"opId": op.op_id, "status": "rejected", "error": {"code": "VALIDATION_ERROR", "message": "Montant invalide."}})).unwrap());
                continue;
            }
            let mut applied = vec![];
            for c in &op.changes {
                let key = c.record["id"].as_str().unwrap().to_string();
                let mut record = c.record.clone();
                if c.op == Op::Upsert {
                    record["reference"] = json!(format!("REF-{key}"));
                }
                self.write(
                    c.collection,
                    &key,
                    (c.op == Op::Upsert).then(|| record.clone()),
                );
                *self.applied_count.borrow_mut() += 1;
                applied.push(json!({"collection": c.collection, "op": c.op, "key": key, "record": if c.op == Op::Upsert { record } else { Value::Null }}));
            }
            results.push(
                serde_json::from_value(
                    json!({"opId": op.op_id, "status": "applied", "applied": applied}),
                )
                .unwrap(),
            );
        }
        if std::mem::take(&mut *self.lose_next_response.borrow_mut()) {
            return Err(RemoteError::Network("réponse perdue".into()));
        }
        Ok(results)
    }
}

fn tx(id: &str, amount: i64) -> Change {
    Change {
        collection: "transactions".into(),
        op: Op::Upsert,
        key: id.into(),
        record: json!({"id": id, "amount": amount}),
    }
}

fn sync(db: &LocalDb) -> Sync<'_> {
    Sync {
        db,
        device_id: "DSK-1",
        tenant_id: "T-001",
    }
}

#[test]
fn offline_entries_are_sent_once_even_when_responses_are_lost() {
    pollster::block_on(async {
        let server = Fake::default();
        server.write("members", "M-1", Some(json!({"id": "M-1", "name": "Awa"})));
        let db = LocalDb::open_in_memory(&[9u8; 32]).unwrap();
        let s = sync(&db);
        assert!(s.run(&server, 0).await.unwrap().full);

        // En ligne : appliqué tout de suite, version canonique rendue.
        let applied = s
            .commit(
                Some(&server),
                "op-online",
                Some("U-1"),
                "t0",
                &[tx("TR-1", 100)],
                None,
            )
            .await
            .unwrap();
        assert_eq!(applied[0].record["reference"], "REF-TR-1");

        // Coupure : deux saisies hors ligne, une saisie hors périmètre refusée.
        *server.offline.borrow_mut() = true;
        s.commit(
            Some(&server),
            "op-2",
            Some("U-1"),
            "t1",
            &[tx("TR-2", 200)],
            None,
        )
        .await
        .unwrap();
        s.commit(
            None::<&Fake>,
            "op-3",
            Some("U-1"),
            "t2",
            &[tx("TR-3", -5)],
            None,
        )
        .await
        .unwrap();
        let cashbox = Change {
            collection: "cashboxes".into(),
            op: Op::Upsert,
            key: "CX".into(),
            record: json!({"id": "CX"}),
        };
        assert!(matches!(
            s.commit(Some(&server), "op-4", None, "t3", &[cashbox], None)
                .await,
            Err(SyncError::OnlineRequired)
        ));
        assert_eq!(db.counts().unwrap().pending, 2);
        assert!(matches!(
            s.run(&server, DAY / 2).await,
            Err(SyncError::Remote(RemoteError::Network(_)))
        ));

        // Retour du réseau, mais la réponse du premier envoi se perd : renvoi sans double écriture.
        *server.offline.borrow_mut() = false;
        *server.lose_next_response.borrow_mut() = true;
        assert!(s.run(&server, DAY / 2).await.is_err());
        let report = s.run(&server, DAY / 2).await.unwrap();
        assert_eq!((report.pushed, report.rejected, report.full), (1, 1, true));
        assert_eq!(
            *server.applied_count.borrow(),
            2,
            "TR-1 et TR-2, chacune une seule fois"
        );
        assert_eq!(db.counts().unwrap().pending, 0);
        assert_eq!(db.counts().unwrap().rejected, 1);
        assert_eq!(
            db.record("transactions", "TR-2").unwrap().unwrap()["reference"],
            "REF-TR-2"
        );
        assert!(
            db.record("transactions", "TR-3").unwrap().is_none(),
            "une saisie refusée n'est plus affichée"
        );
    });
}

#[test]
fn incremental_pull_keeps_pending_entries_on_top() {
    pollster::block_on(async {
        let server = Fake::default();
        server.write("members", "M-1", Some(json!({"id": "M-1", "name": "Awa"})));
        let db = LocalDb::open_in_memory(&[8u8; 32]).unwrap();
        let s = sync(&db);
        s.run(&server, 0).await.unwrap();
        s.commit(
            None::<&Fake>,
            "op-m",
            None,
            "t",
            &[Change {
                collection: "members".into(),
                op: Op::Upsert,
                key: "M-1".into(),
                record: json!({"id": "M-1", "name": "Awa Diop"}),
            }],
            None,
        )
        .await
        .unwrap();

        // Le serveur modifie M-1 et ajoute M-2 : synchro incrémentale (pas de nouvelle synchro complète).
        server.write(
            "members",
            "M-1",
            Some(json!({"id": "M-1", "name": "Awa (serveur)"})),
        );
        server.write("members", "M-2", Some(json!({"id": "M-2", "name": "Ali"})));
        *server.offline.borrow_mut() = false;
        let fulls = *server.full_calls.borrow();
        // Envoi du journal puis rattrapage.
        let report = s.run(&server, 3600).await.unwrap();
        assert!(!report.full);
        assert_eq!(*server.full_calls.borrow(), fulls);
        assert_eq!(db.record("members", "M-2").unwrap().unwrap()["name"], "Ali");
        assert_eq!(
            db.record("members", "M-1").unwrap().unwrap()["name"],
            "Awa Diop",
            "la saisie du poste a été envoyée"
        );

        // Une synchro complète par jour au moins.
        assert!(s.run(&server, 2 * DAY).await.unwrap().full);
    });
}

#[test]
fn another_tenant_with_pending_entries_is_refused() {
    pollster::block_on(async {
        let server = Fake::default();
        let db = LocalDb::open_in_memory(&[7u8; 32]).unwrap();
        db.set_meta("tenantId", "T-OTHER").unwrap();
        db.commit_local("op-x", None, "t", &[tx("TR-X", 1)], None)
            .unwrap();
        assert!(matches!(
            sync(&db).run(&server, 0).await,
            Err(SyncError::TenantMismatch)
        ));
        assert!(matches!(
            sync(&db)
                .commit(None::<&Fake>, "op-y", None, "t", &[tx("TR-Y", 1)], None)
                .await,
            Err(SyncError::TenantMismatch)
        ));
    });
}
