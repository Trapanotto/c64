// Baut den Rust-Kern nach WASM und kopiert Kern und freie ROMs nach web/public.
import { spawnSync } from 'node:child_process';
import { cpSync, copyFileSync, existsSync, mkdirSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const webDir = resolve(here, '..');
const root = resolve(webDir, '..');

function fail(msg) {
  console.error('\nFehler: ' + msg);
  process.exit(1);
}

console.log('> cargo build --release -p c64-wasm --target wasm32-unknown-unknown');
const r = spawnSync('cargo', ['build', '--release', '-p', 'c64-wasm', '--target', 'wasm32-unknown-unknown'], {
  cwd: root,
  stdio: 'inherit',
  shell: process.platform === 'win32',
});
if (r.error) fail('cargo konnte nicht gestartet werden (' + r.error.message + '). Rust installieren: https://rustup.rs');
if (r.status !== 0) {
  fail('Der Build ist fehlgeschlagen. Fehlt das Ziel? Dann: rustup target add wasm32-unknown-unknown');
}

const wasm = join(root, 'target', 'wasm32-unknown-unknown', 'release', 'c64_wasm.wasm');
if (!existsSync(wasm)) fail('c64_wasm.wasm nicht gefunden: ' + wasm);
mkdirSync(join(webDir, 'public'), { recursive: true });
copyFileSync(wasm, join(webDir, 'public', 'c64.wasm'));
console.log('> public/c64.wasm');

const romSrc = join(root, 'roms', 'open');
if (!existsSync(romSrc)) fail('Ordner roms/open fehlt: ' + romSrc);
const romDst = join(webDir, 'public', 'roms', 'open');
mkdirSync(romDst, { recursive: true });
cpSync(romSrc, romDst, { recursive: true });
console.log('> public/roms/open/ (' + readdirSync(romDst).join(', ') + ')');
