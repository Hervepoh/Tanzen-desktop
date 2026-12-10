// Prépare `dist/`, l'interface embarquée dans l'application :
//  - `dist/`         : interface Tanzen (build `npm run build:desktop` du dépôt Tanzen), si fournie ;
//  - `dist/licence/` : écran de licence du poste (dossier `ui/`).
// Sans interface Tanzen (build local ou CI sans accès au dépôt web), `dist/index.html` ouvre
// l'écran de licence.
//
// Usage : node scripts/prepare-frontend.mjs [chemin vers dist-desktop]  (ou TANZEN_WEB_DIST)
import { cpSync, existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const root = resolve(import.meta.dirname, '..');
const dist = join(root, 'dist');
const web = process.argv[2] ?? process.env.TANZEN_WEB_DIST ?? '';

rmSync(dist, { recursive: true, force: true });
mkdirSync(dist, { recursive: true });

if (web && existsSync(join(web, 'index.html'))) {
  cpSync(web, dist, { recursive: true });
  // Pas de service worker ni de manifeste PWA dans l'application.
  for (const file of ['sw.js', 'precache.json', 'manifest.webmanifest']) rmSync(join(dist, file), { force: true });
  console.log(`Interface Tanzen : ${web}`);
} else {
  writeFileSync(join(dist, 'index.html'), '<!doctype html><meta charset="utf-8"><meta http-equiv="refresh" content="0; url=/licence/"><title>Tanzen Desktop</title>\n');
  console.log('Interface Tanzen absente : écran de licence seul.');
}
cpSync(join(root, 'ui'), join(dist, 'licence'), { recursive: true });
