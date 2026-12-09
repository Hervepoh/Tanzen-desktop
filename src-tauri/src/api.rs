//! Appels à l'API Tanzen pour l'activation et le renouvellement en ligne.
use serde::Deserialize;
use serde_json::Value;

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

#[derive(Debug)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

pub struct Api {
    base: String,
    client: reqwest::Client,
}

impl Api {
    pub fn new(base: &str, user_agent: &str) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("client HTTP");
        Api {
            base: base.trim_end_matches('/').to_string(),
            client,
        }
    }

    /// `POST {path}` authentifié ; rend le champ `license` de la réponse.
    pub async fn post_for_license(
        &self,
        path: &str,
        bearer: &str,
        body: Value,
    ) -> Result<String, ApiError> {
        let response = self
            .client
            .post(format!("{}/{}", self.base, path.trim_start_matches('/')))
            .bearer_auth(bearer)
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError {
                code: "NETWORK_ERROR".into(),
                message: format!("Serveur Tanzen injoignable : {e}"),
            })?;
        let status = response.status();
        let envelope: Envelope = response.json().await.map_err(|_| ApiError {
            code: "BAD_RESPONSE".into(),
            message: format!("Réponse inattendue du serveur (HTTP {status})."),
        })?;
        if !status.is_success() {
            let error = envelope.error.unwrap_or(ApiErrorBody {
                code: None,
                message: None,
            });
            return Err(ApiError {
                code: error
                    .code
                    .unwrap_or_else(|| format!("HTTP_{}", status.as_u16())),
                message: error
                    .message
                    .unwrap_or_else(|| format!("Erreur du serveur (HTTP {status}).")),
            });
        }
        envelope
            .data
            .and_then(|d| d.get("license").and_then(Value::as_str).map(str::to_string))
            .ok_or(ApiError {
                code: "BAD_RESPONSE".into(),
                message: "Le serveur n'a pas renvoyé de licence.".into(),
            })
    }
}
