# Tanzen Desktop

Application Windows de Tanzen, utilisable hors ligne. Construite avec [Tauri 2](https://tauri.app) :
la logique critique (licences, identité du poste, horloge) est en Rust, l'interface est web.

## Organisation

| Dossier | Rôle |
|---|---|
| `crates/tanzen-core` | Cœur sans Tauri ni réseau, testé partout : licence signée, clé du poste, codes hors ligne, anti-retour d'horloge, état scellé. |
| `src-tauri` | Application : coffre Windows, appels à l'API, commandes exposées à l'interface. |
| `ui` | Écran de licence (phase 1). L'interface Tanzen complète arrive en phase 2. |

## Licence d'un poste

1. Au premier lancement, le poste crée sa clé Ed25519. La clé privée reste dans le
   Gestionnaire d'identifiants Windows.
2. **Activation** : en ligne (`POST desktop/devices/activate`), ou par un code `TZA1.` saisi dans
   Tanzen (Paramètres > Hors ligne > Postes) sur un appareil connecté. Le gestionnaire télécharge
   alors la licence (`.tzlic`) et l'ouvre sur le poste.
3. La licence est signée par l'API (`LicenseSigner`) et vérifiée par l'application avec la clé
   publique embarquée au build. Elle est liée à la clé du poste et à l'empreinte de la machine.
4. **Durée hors ligne** : réglée dans le backoffice (30 jours par défaut). Passé `refreshBy`, le
   poste passe en lecture seule.
5. **Renouvellement** : en ligne (le poste signe un horodatage), ou par un code `TZR1.` valable
   7 jours.

### Protections

- **Retour d'horloge** : l'application retient l'heure la plus avancée vue (dans le fichier
  d'état et dans le coffre). Un recul de plus de 10 minutes met le poste en lecture seule
  jusqu'au prochain renouvellement. Une licence plus récente, émise à l'heure du serveur, corrige
  une horloge réglée par erreur dans le futur.
- **Ancienne licence réinstallée** : refusée. L'émission la plus récente est gardée dans le coffre.
- **Fichier d'état modifié à la main** : scellé par un HMAC. Le poste passe en lecture seule jusqu'à
  la prochaine licence du serveur.
- **Poste désactivé** dans le backoffice : lecture seule définitive, au prochain contact avec l'API.

## Développer

Prérequis : Rust stable, Node 22. Sous Linux, les paquets WebKitGTK de Tauri.

```bash
npm ci
cargo test -p tanzen-core      # tests du cœur
npm run dev                    # lancer l'application
npm run build                  # installeurs (Windows : NSIS et MSI)
```

Variables de build :

- `TANZEN_LICENSE_KEYS` : `k1:BASE64[;k2:BASE64]`, clés publiques de l'API
  (`php spark desktop:keygen`). Plusieurs clés permettent une rotation sans casser les licences
  déjà émises.
- `TANZEN_API_BASE_URL` : défaut `https://app.tanzen.cm/api/v1`.

Le test `compatible_with_the_php_api` vérifie une licence et une signature produites par le vrai
code PHP de l'API (`tests/fixtures/php-license.json`).
