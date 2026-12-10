// Prépare une release : écrit la configuration Tauri de release (version, updater) et,
// après le build, le manifeste `latest.json` lu par l'updater des postes installés.
//
//   node scripts/release-config.mjs config <version> <fichier-sortie>
//   node scripts/release-config.mjs manifest <version> <dossier-assets> <url-de-base>
import { readFileSync, writeFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const [mode, version, ...rest] = process.argv.slice(2);
if (!/^\d+\.\d+\.\d+$/.test(version ?? '')) {
  console.error(`Version invalide : « ${version} » (attendu X.Y.Z, tag vX.Y.Z).`);
  process.exit(1);
}

const RELEASES = 'https://github.com/Hervepoh/Tanzen-desktop-releases/releases';

if (mode === 'config') {
  const pubkey = process.env.TAURI_UPDATER_PUBKEY?.trim();
  if (!pubkey) {
    console.error('Variable TAURI_UPDATER_PUBKEY absente : clé publique de l’updater requise.');
    process.exit(1);
  }
  const config = {
    version,
    build: { beforeBuildCommand: '' },
    bundle: { createUpdaterArtifacts: true },
    plugins: {
      updater: {
        pubkey,
        endpoints: [`${RELEASES}/latest/download/latest.json`],
        windows: { installMode: 'passive' },
      },
    },
  };
  writeFileSync(rest[0], JSON.stringify(config, null, 2));
} else if (mode === 'manifest') {
  const [dir, baseUrl] = rest;
  const setup = readdirSync(dir).find((f) => f.endsWith('-setup.exe'));
  if (!setup) {
    console.error(`Aucun installeur NSIS dans ${dir}.`);
    process.exit(1);
  }
  const signature = readFileSync(join(dir, `${setup}.sig`), 'utf8').trim();
  const manifest = {
    version,
    notes: process.env.RELEASE_NOTES || `Tanzen Desktop ${version}`,
    pub_date: new Date().toISOString(),
    platforms: {
      'windows-x86_64': { signature, url: `${baseUrl}/${setup}` },
    },
  };
  writeFileSync(join(dir, 'latest.json'), JSON.stringify(manifest, null, 2));
} else {
  console.error('Usage : release-config.mjs config|manifest …');
  process.exit(1);
}
