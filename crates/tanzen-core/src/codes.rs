//! Codes transportés à la main quand le poste n'a pas de réseau :
//! `TZA1.` (demande d'activation) et `TZR1.` (demande de renouvellement), lus par l'API.
use serde::Serialize;

use crate::b64;

pub const ACTIVATION_PREFIX: &str = "TZA1.";
pub const RENEWAL_PREFIX: &str = "TZR1.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Activation<'a> {
    name: &'a str,
    fp: &'a str,
    #[serde(rename = "pub")]
    public_key: &'a str,
    app_version: &'a str,
    os: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Renewal<'a> {
    device_id: &'a str,
    ts: i64,
    sig: &'a str,
}

pub fn activation_code(
    name: &str,
    fingerprint: &str,
    public_key: &str,
    app_version: &str,
    os: &str,
) -> String {
    let json = serde_json::to_vec(&Activation {
        name,
        fp: fingerprint,
        public_key,
        app_version,
        os,
    })
    .expect("JSON");
    format!("{ACTIVATION_PREFIX}{}", b64::url_encode(&json))
}

pub fn renewal_code(device_id: &str, timestamp: i64, signature: &str) -> String {
    let json = serde_json::to_vec(&Renewal {
        device_id,
        ts: timestamp,
        sig: signature,
    })
    .expect("JSON");
    format!("{RENEWAL_PREFIX}{}", b64::url_encode(&json))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(code: &str, prefix: &str) -> serde_json::Value {
        let body = code.strip_prefix(prefix).unwrap();
        serde_json::from_slice(&b64::url_decode(body).unwrap()).unwrap()
    }

    #[test]
    fn codes_carry_the_fields_the_api_reads() {
        let a = decode(
            &activation_code("Caisse 1", "ab", "PUB", "0.1.0", "Windows 11"),
            ACTIVATION_PREFIX,
        );
        assert_eq!(a["name"], "Caisse 1");
        assert_eq!(a["fp"], "ab");
        assert_eq!(a["pub"], "PUB");
        assert_eq!(a["appVersion"], "0.1.0");
        let r = decode(&renewal_code("DSK-1", 42, "SIG"), RENEWAL_PREFIX);
        assert_eq!(
            r,
            serde_json::json!({"deviceId": "DSK-1", "ts": 42, "sig": "SIG"})
        );
    }
}
