//! Scénarios de bout en bout du cœur, et compatibilité avec l'API PHP.
use std::sync::Arc;

use ed25519_dalek::SigningKey;
use rand_core::OsRng;
use tanzen_core::b64;
use tanzen_core::device::DeviceKey;
use tanzen_core::license::{self, testing};
use tanzen_core::state::DEVICE_KEY;
use tanzen_core::{Licensing, MemorySecretStore, Mode, ReadOnlyReason, SecretStore, TrustedKeys};

const DAY: i64 = 86_400;
const T0: i64 = 1_765_000_000;

struct Setup {
    engine: Licensing,
    server: SigningKey,
    secrets: Arc<MemorySecretStore>,
    dir: tempfile::TempDir,
}

fn setup() -> Setup {
    let server = SigningKey::generate(&mut OsRng);
    let mut keys = TrustedKeys::default();
    keys.insert("k1", server.verifying_key());
    let secrets = Arc::new(MemorySecretStore::default());
    let dir = tempfile::tempdir().unwrap();
    let engine = Licensing::new(
        secrets.clone(),
        dir.path().join("license-state.json"),
        keys,
        "ab".repeat(32),
    );
    Setup {
        engine,
        server,
        secrets,
        dir,
    }
}

impl Setup {
    fn license(&self, iat: i64, days: u32) -> String {
        testing::sign(
            &self.server,
            &testing::payload(
                &self.engine.public_key().unwrap(),
                &"ab".repeat(32),
                iat,
                days,
            ),
        )
    }
}

#[test]
fn activation_then_offline_period_then_renewal() {
    let s = setup();
    assert_eq!(s.engine.status(T0).unwrap().mode, Mode::NotActivated);
    assert!(
        s.engine
            .activation_code("Caisse", "0.1.0", "Windows")
            .unwrap()
            .starts_with("TZA1.")
    );

    let status = s.engine.install(&s.license(T0, 30), T0 + 60).unwrap();
    assert_eq!((status.mode, status.days_left), (Mode::Active, Some(29)));
    assert_eq!(
        s.engine.status(T0 + 31 * DAY).unwrap().reason,
        Some(ReadOnlyReason::OfflineTooLong)
    );

    // Renouvellement par code : horodatages strictement croissants.
    let a = s.engine.refresh_proof(T0 + 31 * DAY).unwrap();
    let b = s.engine.refresh_proof(T0 + 31 * DAY).unwrap();
    assert!(b.timestamp > a.timestamp);
    assert!(
        s.engine
            .renewal_code(T0 + 31 * DAY)
            .unwrap()
            .starts_with("TZR1.")
    );
    assert_eq!(
        s.engine
            .install(&s.license(T0 + 31 * DAY, 30), T0 + 31 * DAY)
            .unwrap()
            .mode,
        Mode::Active
    );
    // Une licence plus ancienne ne remplace pas la nouvelle.
    assert_eq!(
        s.engine
            .install(&s.license(T0, 30), T0 + 31 * DAY)
            .unwrap_err()
            .code(),
        "LICENSE_OUTDATED"
    );
}

#[test]
fn clock_rollback_is_caught_until_the_server_says_otherwise() {
    let s = setup();
    s.engine.install(&s.license(T0, 30), T0).unwrap();
    s.engine.status(T0 + 20 * DAY).unwrap();
    // L'utilisateur recule l'horloge de 15 jours pour prolonger sa période hors ligne.
    assert_eq!(
        s.engine.status(T0 + 5 * DAY).unwrap().reason,
        Some(ReadOnlyReason::ClockRollback)
    );
    // Effacer le fichier d'état n'efface pas le point haut gardé dans le coffre.
    std::fs::remove_file(s.dir.path().join("license-state.json")).unwrap();
    assert_eq!(
        s.engine.status(T0 + 5 * DAY).unwrap().mode,
        Mode::NotActivated
    );
    s.engine.install(&s.license(T0, 30), T0 + 5 * DAY).unwrap();
    assert_eq!(
        s.engine.status(T0 + 5 * DAY).unwrap().reason,
        Some(ReadOnlyReason::ClockRollback)
    );
}

#[test]
fn a_clock_set_in_the_future_is_corrected_by_a_fresh_license() {
    let s = setup();
    s.engine.install(&s.license(T0, 30), T0).unwrap();
    s.engine.status(T0 + 400 * DAY).unwrap(); // horloge réglée par erreur en l'an prochain
    assert_eq!(
        s.engine.status(T0 + DAY).unwrap().reason,
        Some(ReadOnlyReason::ClockRollback)
    );
    let status = s
        .engine
        .install(&s.license(T0 + DAY, 30), T0 + DAY)
        .unwrap();
    assert_eq!(status.mode, Mode::Active);
}

#[test]
fn hand_edited_state_and_deactivation_force_read_only() {
    let s = setup();
    s.engine.install(&s.license(T0, 30), T0).unwrap();
    let path = s.dir.path().join("license-state.json");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"lastSignedAt\": 0"));
    std::fs::write(
        &path,
        text.replace("\"lastSignedAt\": 0", "\"lastSignedAt\": 1"),
    )
    .unwrap();
    assert_eq!(
        s.engine.status(T0 + DAY).unwrap().reason,
        Some(ReadOnlyReason::Integrity)
    );
    // Le scellé est rétabli seulement par une licence du serveur.
    assert_eq!(
        s.engine.status(T0 + DAY).unwrap().reason,
        Some(ReadOnlyReason::Integrity)
    );
    assert_eq!(
        s.engine
            .install(&s.license(T0 + DAY, 30), T0 + DAY)
            .unwrap()
            .mode,
        Mode::Active
    );

    s.engine.mark_deactivated().unwrap();
    let status = s.engine.status(T0 + DAY).unwrap();
    assert_eq!(
        (status.reason, status.should_refresh),
        (Some(ReadOnlyReason::Deactivated), false)
    );
}

#[test]
fn a_license_for_another_device_is_refused() {
    let s = setup();
    let other = DeviceKey::generate();
    let token = testing::sign(
        &s.server,
        &testing::payload(&other.public_b64(), &"ab".repeat(32), T0, 30),
    );
    assert_eq!(
        s.engine.install(&token, T0).unwrap_err().code(),
        "LICENSE_WRONG_DEVICE"
    );
    let _ = s.secrets.get(DEVICE_KEY).unwrap().unwrap();
}

/// Licence et signature produites par le vrai code PHP de l'API (`LicenseSigner`, sodium).
#[test]
fn compatible_with_the_php_api() {
    let f: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/php-license.json")).unwrap();
    let s = |k: &str| f[k].as_str().unwrap().to_string();
    let keys = TrustedKeys::parse(&format!("k1:{}", s("serverPub"))).unwrap();
    let payload = license::verify(&s("token"), &keys, &s("devicePub"), &s("fp")).unwrap();
    assert_eq!(
        (
            payload.device_id.as_str(),
            payload.tenant_name.as_str(),
            payload.offline_days
        ),
        ("DSK-FIXTURE", "Coopérative Sutura", 30)
    );

    let device = DeviceKey::from_seed(&b64::std_decode(&s("deviceSeed")).unwrap()).unwrap();
    assert_eq!(device.public_b64(), s("devicePub"));
    assert_eq!(
        device.sign_refresh("DSK-FIXTURE", f["refreshTs"].as_i64().unwrap()),
        s("refreshSig")
    );
}
