//! Anti-retour d'horloge. L'application retient l'heure la plus avancée qu'elle a vue
//! (« point haut »), et l'heure d'émission de chaque licence (heure du serveur). Si l'horloge
//! de Windows revient en arrière au-delà d'une tolérance, le poste passe en lecture seule
//! jusqu'au prochain renouvellement en ligne.

/// Retour en arrière toléré (resynchronisation NTP, changement d'heure manuel léger), en secondes.
pub const ROLLBACK_TOLERANCE: i64 = 10 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockReading {
    /// Heure retenue pour les échéances : jamais antérieure au point haut.
    pub effective_now: i64,
    pub rolled_back: bool,
}

/// Lit l'heure système `now` par rapport au point haut `high_water`.
pub fn observe(now: i64, high_water: i64) -> ClockReading {
    ClockReading {
        effective_now: now.max(high_water),
        rolled_back: now + ROLLBACK_TOLERANCE < high_water,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_rollback_beyond_tolerance_only() {
        assert_eq!(
            observe(1_000, 900),
            ClockReading {
                effective_now: 1_000,
                rolled_back: false
            }
        );
        assert_eq!(
            observe(1_000, 1_000 + ROLLBACK_TOLERANCE),
            ClockReading {
                effective_now: 1_600,
                rolled_back: false
            }
        );
        let back = observe(1_000, 1_000 + ROLLBACK_TOLERANCE + 1);
        assert!(back.rolled_back);
        assert_eq!(back.effective_now, 1_601);
    }
}
