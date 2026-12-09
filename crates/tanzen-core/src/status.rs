//! État de la licence, tel que l'affiche l'application.
use serde::Serialize;

use crate::clock::ClockReading;
use crate::license::LicensePayload;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    NotActivated,
    Active,
    ReadOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReadOnlyReason {
    /// Pas de renouvellement depuis plus que la durée hors ligne autorisée.
    OfflineTooLong,
    /// Abonnement échu à la date connue de la licence.
    SubscriptionEnded,
    /// Horloge de Windows revenue en arrière.
    ClockRollback,
    /// État local modifié hors de l'application.
    Integrity,
    /// Poste désactivé depuis le backoffice.
    Deactivated,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseStatus {
    pub mode: Mode,
    pub reason: Option<ReadOnlyReason>,
    pub device_id: Option<String>,
    pub tenant_id: Option<String>,
    pub tenant_name: Option<String>,
    pub plan: Option<String>,
    pub modules: Vec<String>,
    pub offline_days: Option<u32>,
    /// Échéance de renouvellement (secondes Unix).
    pub refresh_by: Option<i64>,
    /// Jours pleins restants avant la lecture seule (0 le dernier jour).
    pub days_left: Option<i64>,
    /// Renouveler maintenant si le réseau le permet (moins d'un tiers du délai, ou 7 jours, restant).
    pub should_refresh: bool,
}

pub struct Facts<'a> {
    pub license: Option<&'a LicensePayload>,
    pub clock: ClockReading,
    pub deactivated: bool,
    pub tampered: bool,
}

pub fn evaluate(f: Facts<'_>) -> LicenseStatus {
    let Some(l) = f.license else {
        return LicenseStatus {
            mode: Mode::NotActivated,
            reason: None,
            device_id: None,
            tenant_id: None,
            tenant_name: None,
            plan: None,
            modules: vec![],
            offline_days: None,
            refresh_by: None,
            days_left: None,
            should_refresh: false,
        };
    };
    let now = f.clock.effective_now;
    let remaining = l.refresh_by - now;
    let reason = if f.deactivated {
        Some(ReadOnlyReason::Deactivated)
    } else if f.tampered {
        Some(ReadOnlyReason::Integrity)
    } else if f.clock.rolled_back {
        Some(ReadOnlyReason::ClockRollback)
    } else if l.sub_end.is_some_and(|end| now > end) {
        Some(ReadOnlyReason::SubscriptionEnded)
    } else if remaining <= 0 {
        Some(ReadOnlyReason::OfflineTooLong)
    } else {
        None
    };
    let period = i64::from(l.offline_days.max(1)) * 86_400;
    LicenseStatus {
        mode: if reason.is_some() {
            Mode::ReadOnly
        } else {
            Mode::Active
        },
        reason,
        device_id: Some(l.device_id.clone()),
        tenant_id: Some(l.tenant_id.clone()),
        tenant_name: Some(l.tenant_name.clone()),
        plan: l.plan.clone(),
        modules: l.modules.clone(),
        offline_days: Some(l.offline_days),
        refresh_by: Some(l.refresh_by),
        days_left: Some((remaining.max(0)) / 86_400),
        should_refresh: !f.deactivated
            && (reason.is_some() || remaining < period / 3 || remaining < 7 * 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::observe;
    use crate::license::testing::payload;

    fn at(l: &LicensePayload, now: i64, hw: i64) -> LicenseStatus {
        evaluate(Facts {
            license: Some(l),
            clock: observe(now, hw),
            deactivated: false,
            tampered: false,
        })
    }

    #[test]
    fn active_then_read_only_after_the_offline_period() {
        let l = payload("P", "f", 0, 30);
        let s = at(&l, 86_400, 0);
        assert_eq!(
            (s.mode, s.days_left, s.should_refresh),
            (Mode::Active, Some(29), false)
        );
        assert!(at(&l, 25 * 86_400, 0).should_refresh);
        let s = at(&l, 30 * 86_400, 0);
        assert_eq!(
            (s.mode, s.reason),
            (Mode::ReadOnly, Some(ReadOnlyReason::OfflineTooLong))
        );
    }

    #[test]
    fn rollback_subscription_and_deactivation() {
        let l = payload("P", "f", 0, 30);
        assert_eq!(
            at(&l, 1_000, 10 * 86_400).reason,
            Some(ReadOnlyReason::ClockRollback)
        );
        let mut ended = l.clone();
        ended.sub_end = Some(5 * 86_400);
        assert_eq!(
            at(&ended, 6 * 86_400, 0).reason,
            Some(ReadOnlyReason::SubscriptionEnded)
        );
        let s = evaluate(Facts {
            license: Some(&l),
            clock: observe(1, 0),
            deactivated: true,
            tampered: false,
        });
        assert_eq!(
            (s.reason, s.should_refresh),
            (Some(ReadOnlyReason::Deactivated), false)
        );
        assert_eq!(
            evaluate(Facts {
                license: None,
                clock: observe(1, 0),
                deactivated: false,
                tampered: false
            })
            .mode,
            Mode::NotActivated
        );
    }
}
