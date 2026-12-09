//! Empreinte de la machine : SHA-256 (hex) d'identifiants stables du système.
//!
//! Windows : `MachineGuid` (HKLM\SOFTWARE\Microsoft\Cryptography), qui ne change qu'à la
//! réinstallation de Windows. Volontairement un seul identifiant : un changement de disque ou
//! de carte réseau ne doit pas faire perdre la licence. L'empreinte sert à reconnaître une
//! réinstallation de l'application sur la même machine, pas à empêcher la copie : c'est la clé
//! privée du poste, gardée dans le coffre Windows, qui prouve son identité.
use sha2::{Digest, Sha256};

const DOMAIN: &str = "tanzen-desktop-fp-v1";

/// Empreinte à partir d'identifiants `(nom, valeur)` ; l'ordre est normalisé.
pub fn fingerprint_from(ids: &[(&str, &str)]) -> String {
    let mut sorted: Vec<_> = ids
        .iter()
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_lowercase()))
        .collect();
    sorted.sort();
    let mut hasher = Sha256::new();
    hasher.update(DOMAIN.as_bytes());
    for (k, v) in sorted {
        hasher.update(b"\n");
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// Empreinte de la machine courante.
pub fn machine_fingerprint() -> Result<String, String> {
    let id = machine_id()?;
    Ok(fingerprint_from(&[("machine", &id)]))
}

#[cfg(windows)]
fn machine_id() -> Result<String, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            "SOFTWARE\\Microsoft\\Cryptography",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .map_err(|e| format!("MachineGuid illisible : {e}"))?;
    key.get_value::<String, _>("MachineGuid")
        .map_err(|e| format!("MachineGuid illisible : {e}"))
}

#[cfg(not(windows))]
fn machine_id() -> Result<String, String> {
    for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Ok(id) = std::fs::read_to_string(path)
            && !id.trim().is_empty()
        {
            return Ok(id.trim().to_string());
        }
    }
    Err("identifiant de machine introuvable".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_and_order_independent() {
        let a = fingerprint_from(&[("machine", "ABC"), ("os", "win")]);
        let b = fingerprint_from(&[("os", "WIN "), ("machine", "abc")]);
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, fingerprint_from(&[("machine", "abd")]));
    }
}
