//! Appels à l'API Tanzen (activation, renouvellement, synchro). Le jeton de session est celui
//! de l'utilisateur connecté dans l'interface (coffre Windows, espace « web »).
use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;
use tanzen_core::sync::{Feed, FullSnapshot, PushOp, PushResult, RemoteError, Server};

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    data: Option<Value>,
    #[serde(default)]
    error: Option<ApiErrorBody>,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    code: Option<String>,
    message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    /// 0 : réseau.
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl From<ApiError> for RemoteError {
    fn from(e: ApiError) -> Self {
        if e.status == 0 {
            RemoteError::Network(e.message)
        } else {
            RemoteError::Api {
                status: e.status,
                code: e.code,
                message: e.message,
            }
        }
    }
}

pub struct Api {
    base: String,
    client: reqwest::Client,
}

impl Api {
    pub fn new(base: &str, user_agent: &str) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("client HTTP");
        Api {
            base: base.trim_end_matches('/').to_string(),
            client,
        }
    }

    /// Requête authentifiée ; rend le champ `data` de l'enveloppe `{success, data}`.
    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        bearer: &str,
        body: Option<&Value>,
    ) -> Result<Value, ApiError> {
        let mut request = self
            .client
            .request(
                method,
                format!("{}/{}", self.base, path.trim_start_matches('/')),
            )
            .bearer_auth(bearer)
            .header("Accept", "application/json");
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|e| ApiError {
            status: 0,
            code: "NETWORK_ERROR".into(),
            message: format!("Serveur Tanzen injoignable : {e}"),
        })?;
        let status = response.status();
        let envelope: Envelope = response.json().await.map_err(|_| ApiError {
            status: status.as_u16().max(1),
            code: "BAD_RESPONSE".into(),
            message: format!("Réponse inattendue du serveur (HTTP {status})."),
        })?;
        if !status.is_success() {
            let error = envelope.error.unwrap_or(ApiErrorBody {
                code: None,
                message: None,
            });
            return Err(ApiError {
                status: status.as_u16(),
                code: error
                    .code
                    .unwrap_or_else(|| format!("HTTP_{}", status.as_u16())),
                message: error
                    .message
                    .unwrap_or_else(|| format!("Erreur du serveur (HTTP {status}).")),
            });
        }
        Ok(envelope.data.unwrap_or(Value::Null))
    }

    /// `POST {path}` ; rend le champ `license` de la réponse.
    pub async fn post_for_license(
        &self,
        path: &str,
        bearer: &str,
        body: Value,
    ) -> Result<String, ApiError> {
        let data = self
            .call(reqwest::Method::POST, path, bearer, Some(&body))
            .await?;
        data.get("license")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or(ApiError {
                status: 502,
                code: "BAD_RESPONSE".into(),
                message: "Le serveur n'a pas renvoyé de licence.".into(),
            })
    }
}

/// L'API vue par la synchro (`tanzen_core::sync::Server`).
pub struct HttpServer<'a> {
    pub api: &'a Api,
    pub bearer: String,
}

fn bad(message: &str) -> RemoteError {
    RemoteError::Api {
        status: 502,
        code: "BAD_RESPONSE".into(),
        message: message.into(),
    }
}

impl Server for HttpServer<'_> {
    async fn full(&self) -> Result<FullSnapshot, RemoteError> {
        let schema = self
            .api
            .call(reqwest::Method::GET, "store/schema", &self.bearer, None)
            .await?;
        let mut key_fields = BTreeMap::new();
        for entry in schema
            .as_array()
            .ok_or_else(|| bad("Schéma du store illisible."))?
        {
            if let (Some(name), Some(fields)) =
                (entry["name"].as_str(), entry["keyFields"].as_array())
            {
                key_fields.insert(
                    name.to_string(),
                    fields
                        .iter()
                        .filter_map(|f| f.as_str().map(str::to_string))
                        .collect(),
                );
            }
        }
        let store = self
            .api
            .call(reqwest::Method::GET, "store", &self.bearer, None)
            .await?;
        let collections = serde_json::from_value(store["collections"].clone())
            .map_err(|_| bad("Collections illisibles."))?;
        Ok(FullSnapshot {
            tenant_id: store["tenantId"].as_str().unwrap_or_default().to_string(),
            cursor: store["cursor"]
                .as_i64()
                .ok_or_else(|| bad("Curseur de synchro absent : mettez à jour le serveur."))?,
            collections,
            key_fields,
        })
    }

    async fn changes(&self, since: i64) -> Result<Feed, RemoteError> {
        let data = self
            .api
            .call(
                reqwest::Method::GET,
                &format!("store/changes?since={since}"),
                &self.bearer,
                None,
            )
            .await?;
        serde_json::from_value(data).map_err(|_| bad("Flux de changements illisible."))
    }

    async fn push(
        &self,
        device_id: &str,
        ops: &[PushOp<'_>],
    ) -> Result<Vec<PushResult>, RemoteError> {
        let body = serde_json::json!({ "deviceId": device_id, "ops": ops });
        let data = self
            .api
            .call(
                reqwest::Method::POST,
                "sync/push",
                &self.bearer,
                Some(&body),
            )
            .await?;
        serde_json::from_value(data["results"].clone())
            .map_err(|_| bad("Résultat de synchro illisible."))
    }
}
