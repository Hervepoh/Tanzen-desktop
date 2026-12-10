# Tanzen Desktop

Application Windows de Tanzen, utilisable hors ligne. Construite avec [Tauri 2](https://tauri.app) :
la logique critique (licences, identité du poste, horloge) est en Rust, l'interface est web.

## Organisation

| Dossier | Rôle |
|---|---|
| `crates/tanzen-core` | Cœur sans Tauri ni réseau, testé partout : licence signée, clé du poste, codes hors ligne, anti-retour d'horloge, état scellé. |
| `src-tauri` | Application : coffre Windows, appels à l'API, commandes exposées à l'interface. |
| `ui` | Écran de licence (`/licence/`). |
| `scripts/prepare-frontend.mjs` | Assemble `dist/` : interface Tanzen (`npm run build:desktop` du dépôt web) et écran de licence. |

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

## Base locale et synchro (phase 2)

- **Base locale chiffrée** : SQLCipher (AES-256), fichier `tanzen.db` dans le dossier de
  l'application. Sa clé aléatoire est dans le coffre Windows. Le schéma est générique :
  `records` (collection, clé, JSON), `journal`, `meta`. Une nouvelle collection de l'API ne demande
  donc aucune migration.
- **Unité de travail** (`store_commit`) : en ligne, elle part tout de suite à l'API
  (`POST sync/push`, avec un identifiant d'opération), et l'interface reçoit les enregistrements
  canoniques comme sur le web. Hors ligne, elle est écrite en local avec son entrée de journal,
  si toutes ses collections sont dans le périmètre hors ligne (`OFFLINE_COLLECTIONS` :
  transactions, cotisations, remboursements, présences, réunions, votes, fiches membres,
  demandes de prêt). Sinon elle est refusée : « Nécessite une connexion ».
- **Synchro** (au démarrage, toutes les 5 minutes, et par le bouton « Synchroniser ») :
  1. envoi du journal par lots de 50 ;
  2. rattrapage par `GET store/changes?since=` ;
  3. synchro complète une fois par jour, ou après un refus ;
  4. les opérations encore en attente sont réappliquées par-dessus l'état serveur.

  Une opération renvoyée après une coupure n'est jamais appliquée deux fois : l'API garde l'issue
  de chaque identifiant.
- **Saisies refusées** : listées dans l'interface (« Saisies à régulariser »), avec la raison
  donnée par le serveur. Elles sont abandonnées avec un motif, qui est conservé.
- **Écriture** possible seulement avec une licence active. En lecture seule, l'interface affiche
  la raison.

## Développer

Prérequis : Rust stable, Node 22. Sous Linux, les paquets WebKitGTK de Tauri.

```bash
npm ci
cargo test -p tanzen-core      # tests du cœur (licence, base locale, synchro)
# Interface Tanzen : dans le dépôt web, `npm run build:desktop` → dist-desktop
export TANZEN_WEB_DIST=../Tanzen/dist-desktop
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

## Distribution publique et mises à jour

Le code reste privé. Les installeurs sont publiés dans le dépôt **public** `Hervepoh/Tanzen-desktop-releases`, qui ne contient que des GitHub Releases. Lien de téléchargement stable à donner aux clients :
`https://github.com/Hervepoh/Tanzen-desktop-releases/releases/latest`

**Publier une version** : sur `main`, poser un tag `vX.Y.Z` (`git tag v0.2.0 && git push origin v0.2.0`). Le workflow `Release` construit l'interface web depuis `main` de Tanzen, puis l'installeur. Il le signe avec la clé de l'updater et publie dans le dépôt des releases : `…-setup.exe`, `.sig`, `.msi` et `latest.json`.

**Mise à jour automatique** : chaque poste regarde `releases/latest/download/latest.json` au lancement, puis toutes les 6 heures. Le bandeau propose alors « installer et redémarrer ». La signature est vérifiée avec la clé publique embarquée, et une mise à jour non signée par la clé de l'updater est refusée. Les builds de PR et de développement n'ont pas d'updater.

Réglages du dépôt Tanzen-desktop (Settings > Secrets and variables > Actions) :

| Nom | Type | Contenu |
| --- | --- | --- |
| `RELEASES_TOKEN` | secret | jeton fine-grained, dépôt `Tanzen-desktop-releases` seulement, Contents: Read and write |
| `TAURI_SIGNING_PRIVATE_KEY` | secret | clé privée de l'updater (`npx tauri signer generate`) |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | secret | son mot de passe |
| `TAURI_UPDATER_PUBKEY` | variable | clé publique correspondante (contenu du fichier `.pub`) |
| `TANZEN_WEB_TOKEN` | secret | lecture du dépôt Tanzen (déjà en place) |
| `TANZEN_LICENSE_KEYS` | variable | clés publiques des licences (déjà en place) |

Ne perdez pas la clé privée de l'updater : sans elle, les postes installés ne pourront plus recevoir de mise à jour automatique. Il faudrait alors les réinstaller à la main.
