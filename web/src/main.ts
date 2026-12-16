import './style.css';
import { AudioOut } from './audio';
import { MediaKind, ST } from './core';
import { Debugger } from './debugger';
import { Display, type DisplayOptions } from './display';
import { Emu, type MediaMsg, type StatusMsg } from './emu';
import { JoyHub, KeyboardInput, Matrix, readGamepad } from './keyboard';
import type { DirInfo } from './protocol';
import { RomManager } from './roms';
import { loadSettings, saveSettings, type Settings } from './settings';
import { SaveStates } from './states';
import { TouchControls } from './touch';
import { dialog, download, h, initToasts, pickFiles, slider, toast } from './ui';

const params = new URLSearchParams(location.search);
const MOCK = params.get('mock') === '1';
const settings: Settings = loadSettings();
const persist = () => saveSettings(settings);

// ---------- Grundgerüst ----------
const app = document.getElementById('app')!;
const toastBox = h('div', { class: 'toasts', 'aria-live': 'polite' });
initToasts(toastBox);
const canvas = h('canvas', { class: 'screen', 'aria-label': 'C64-Bild' });
const badgeDrive = h('span', { class: 'badge drive', hidden: true }, h('i', { class: 'led' }), '1541');
const badgeState = h('span', { class: 'badge state', hidden: true });
const badgeAudio = h('button', { type: 'button', class: 'badge audio', hidden: true }, 'Ton aus. Klicken zum Starten');
const overlay = h('div', { class: 'overlay', hidden: true, role: 'alert' });
const dropHint = h('div', { class: 'drophint', hidden: true }, 'Datei hier ablegen');
const stage = h('div', { class: 'stage', tabindex: '0', role: 'application', 'aria-label': 'C64-Bildschirm. Hier klicken, damit die Tastatur den C64 steuert.' },
  canvas, h('div', { class: 'badges' }, badgeDrive, badgeState, badgeAudio), overlay, dropHint);
const display = new Display(canvas, params.get('canvas2d') === '1');
const emu = new Emu();
const audio = new AudioOut();
const roms = new RomManager();
const dbg = new Debugger(emu);
const states = new SaveStates(emu, display);

const focusStage = () => stage.focus({ preventScroll: true });
let lastStatus: StatusMsg | null = null;

// ---------- Eingabe ----------
const matrix = new Matrix((row, col, down) => emu.send({ t: 'key', row, col, down }));
const joyHub = new JoyHub((port, bits) => emu.send({ t: 'joy', port, bits }));
const restore = (down: boolean) => emu.send({ t: 'restore', down });
const touch = new TouchControls(matrix, restore, (bits) => joyHub.set('touch', bits));
const kbd = new KeyboardInput(matrix, restore, (bits) => joyHub.set('kb', bits), {
  keymap: () => settings.keymap,
  kbJoy: () => settings.kbJoy,
  capture: () => {
    const a = document.activeElement;
    return a === document.body || a === stage || (a !== null && stage.contains(a)) || (a !== null && touch.el.contains(a));
  },
  hotkey: (e) => {
    if (e.repeat) return e.code === 'F9' || e.code === 'F10' || e.code === 'Pause';
    if (e.code === 'F9') { void states.save(states.quickSlot); return true; }
    if (e.code === 'F10') { void states.load(states.quickSlot); return true; }
    if (e.code === 'Pause') { togglePause(); return true; }
    return false;
  },
});
kbd.attach();
stage.addEventListener('focusout', () => { setTimeout(() => { if (!kbd.capturing()) kbd.releaseAll(); }, 0); });
stage.addEventListener('pointerdown', () => { if (document.activeElement !== stage) focusStage(); });
document.addEventListener('close', (e) => { if (e.target instanceof HTMLDialogElement) focusStage(); }, true);

// ---------- Dialoge ----------
const romDlg = roms.dialog();
roms.onChange = () => pushRoms();

function pushRoms(): void {
  const { set, notes } = roms.resolve();
  emu.send({ t: 'roms', roms: set });
  for (const n of notes) toast(n, 'warn');
}

// Anzeige
const displayDlg = dialog('Anzeige', 'dlg-display');
function displayOptions(): DisplayOptions {
  const f = settings.fx;
  const v = (e: { on: boolean; v: number }) => (e.on ? e.v : 0);
  return { crt: settings.crt, scan: v(f.scan), pal: v(f.pal), blur: v(f.blur), mask: v(f.mask), curve: v(f.curve) };
}
function applyDisplay(): void { display.setOptions(displayOptions()); }
function buildDisplayDlg(): void {
  const b = displayDlg.body;
  b.replaceChildren();
  b.append(h('p', { class: 'hint' }, display.mode === 'webgl2'
    ? 'Darstellung: WebGL2.'
    : 'Darstellung: Canvas2D (WebGL2 fehlt). Es gibt nur einfache Scanlines; Überblendung, Unschärfe, Maske und Krümmung sind nicht verfügbar.'));
  const crt = h('input', { type: 'checkbox', id: 'fx-crt', checked: settings.crt });
  crt.addEventListener('change', () => { settings.crt = crt.checked; persist(); applyDisplay(); });
  b.append(h('div', { class: 'fxrow wide' }, crt, h('label', { for: 'fx-crt' }, 'CRT-Filter (aus = scharfe Skalierung)')));
  const rows: [keyof Settings['fx'], string][] = [['scan', 'Scanlines'], ['pal', 'PAL-Farbmischung'], ['blur', 'Unschärfe'], ['mask', 'Maske'], ['curve', 'Krümmung']];
  for (const [key, label] of rows) {
    const e = settings.fx[key];
    const cb = h('input', { type: 'checkbox', id: 'fx-' + key, checked: e.on });
    cb.addEventListener('change', () => { e.on = cb.checked; persist(); applyDisplay(); });
    const sl = slider(label, e.v, (v) => { e.v = v; if (!e.on) { e.on = true; cb.checked = true; } persist(); applyDisplay(); });
    b.append(h('div', { class: 'fxrow' }, cb, h('label', { for: 'fx-' + key }, label), sl));
  }
  b.append(h('div', { class: 'row' }, h('button', { type: 'button', onclick: () => {
    settings.crt = true;
    settings.fx = { scan: { on: true, v: 0.35 }, pal: { on: true, v: 0.6 }, blur: { on: false, v: 0.3 }, mask: { on: false, v: 0.3 }, curve: { on: false, v: 0.3 } };
    persist(); applyDisplay(); buildDisplayDlg();
  } }, 'Standard')));
}
const displayDlgOpen = () => { buildDisplayDlg(); displayDlg.open(); };

// Einstellungen
const settingsDlg = dialog('Einstellungen', 'dlg-settings');
function sel(label: string, id: string, opts: [string, string][], cur: string, on: (v: string) => void): HTMLElement {
  const s = h('select', { id }, ...opts.map(([v, t]) => h('option', { value: v, selected: v === cur }, t)));
  s.addEventListener('change', () => on(s.value));
  return h('div', { class: 'frow' }, h('label', { for: id }, label), s);
}
function buildSettingsDlg(): void {
  const b = settingsDlg.body;
  b.replaceChildren(
    sel('Tastaturbelegung', 's-keymap', [['symbolic', 'Symbolisch (Zeichen wie getippt, deutsche Tastatur)'], ['positional', 'Positionell (Tastenplatz wie auf dem C64)']], settings.keymap, (v) => { settings.keymap = v as Settings['keymap']; persist(); kbd.releaseAll(); }),
    sel('Joystick per Tastatur', 's-kbjoy', [['numpad', 'Ziffernblock (8 4 6 2, 0 = Feuer)'], ['cursor', 'Pfeiltasten + Strg (Feuer)'], ['off', 'Aus']], settings.kbJoy, (v) => { settings.kbJoy = v as Settings['kbJoy']; persist(); kbd.releaseAll(); }),
    sel('Farbschema', 's-theme', [['auto', 'Wie System'], ['dark', 'Dunkel'], ['light', 'Hell']], settings.theme, (v) => { settings.theme = v as Settings['theme']; persist(); applyTheme(); }),
    sel('Touch-Bedienung', 's-touch', [['auto', 'Automatisch (auf Touch-Geräten)'], ['on', 'Immer an'], ['off', 'Aus']], settings.touch, (v) => { settings.touch = v as Settings['touch']; persist(); applyTouch(); }),
    h('p', { class: 'hint' }, 'Im Modus "Pfeiltasten + Strg" steuern die Pfeiltasten den Joystick statt den C64-Cursor.'));
}

// Hilfe
const helpDlg = dialog('Tasten und Hinweise', 'dlg-help');
helpDlg.body.append(
  h('dl', { class: 'keys' },
    ...([
      ['Esc / Bild runter', 'RUN/STOP (im Vollbild: Bild runter)'], ['Bild hoch', 'RESTORE'], ['Tab / linke Alt', 'C= (Commodore-Taste)'],
      ['Strg', 'CTRL'], ['Pos1', 'HOME (mit Shift: CLR)'], ['Rück', 'DEL, Einfg = INST'], ['F1 bis F8', 'Funktionstasten (F2, F4, F6, F8 mit Shift)'],
      ['Pfeiltasten', 'Cursor (hoch und links mit Shift)'], ['Ziffernblock', 'Joystick (Standard): 8 4 6 2, 0 = Feuer'],
      ['F9 / F10', 'Schnellspeichern / Schnellladen'], ['Pause', 'Pause ein/aus'],
    ] as [string, string][]).flatMap(([a, b]) => [h('dt', {}, a), h('dd', {}, b)])),
  h('p', { class: 'hint' }, 'Datei öffnen: auf das Fenster ziehen oder "Laden" benutzen. Unterstützt: PRG, P00, T64, D64, G64, CRT.'),
  h('p', { class: 'hint' }, 'Tastatur geht an den C64, wenn das Bild den Fokus hat (ins Bild klicken).'));

// Disk
const diskDlg = dialog('Diskette und Verzeichnis', 'dlg-disk', () => buildDisk());
let lastDir: { dir: DirInfo; name: string } | null = null;
function buildDisk(): void {
  const b = diskDlg.body;
  const st = lastStatus?.st;
  const inserted = !!st && st[ST.DISK] === 1;
  const hasRom = !!st && st[ST.DRIVE_ROM] === 1;
  b.replaceChildren();
  b.append(h('p', {}, inserted ? 'Im Laufwerk: Disk' + (lastStatus?.dirty ? ' (verändert)' : '') : hasRom ? 'Laufwerk leer.' : 'Keine 1541-ROM geladen. Eine Disk kann nur über das Verzeichnis gestartet werden. ROM im ROM-Dialog laden.'));
  const wp = h('input', { type: 'checkbox', id: 'wp' });
  wp.addEventListener('change', () => emu.send({ t: 'writeProtect', on: wp.checked }));
  b.append(h('div', { class: 'row' },
    h('button', { type: 'button', onclick: () => { void pickAndLoad(); } }, 'Datei wählen'),
    h('button', { type: 'button', disabled: !inserted, onclick: () => { void exportDisk(); } }, 'Disk sichern'),
    h('button', { type: 'button', disabled: !inserted, onclick: () => { emu.send({ t: 'diskEject' }); setTimeout(buildDisk, 150); } }, 'Auswerfen'),
    h('span', { class: 'chk' }, wp, h('label', { for: 'wp' }, 'Schreibschutz'))));
  if (lastDir) {
    b.append(h('h3', {}, lastDir.dir.name ? lastDir.dir.name : lastDir.name));
    const list = h('ul', { class: 'dir' });
    for (const e of lastDir.dir.entries) {
      list.append(h('li', {}, h('button', { type: 'button', onclick: () => { emu.send({ t: 'run', index: e.index }); diskDlg.close(); toast('Starte ' + e.name); } },
        h('span', { class: 'dn' }, '"' + e.name + '"'), h('span', { class: 'dt' }, e.type), h('span', { class: 'db' }, String(e.blocks)))));
    }
    if (lastDir.dir.entries.length === 0) list.append(h('li', { class: 'hint' }, 'Keine Dateien.'));
    b.append(list);
  }
}

// ---------- Dateien ----------
async function pickAndLoad(): Promise<void> {
  const f = await pickFiles('.prg,.p00,.t64,.d64,.g64,.crt,.c64s,.rom,.bin', true);
  if (f.length) void handleFiles(f);
}
const extOf = (n: string) => (n.toLowerCase().match(/\.([a-z0-9]+)$/)?.[1] ?? '');

async function handleFiles(files: File[]): Promise<void> {
  const roms2: File[] = [];
  let mediaDone = false;
  for (const f of files) {
    const ext = extOf(f.name);
    if (ext === 'c64s') { await states.importFile(f); continue; }
    if ((ext === 'rom' || ext === 'bin') && [4096, 8192, 16384].includes(f.size)) { roms2.push(f); continue; }
    if (mediaDone) continue;
    if (f.size > 64 * 1024 * 1024) { toast('"' + f.name + '" ist zu groß.', 'error'); continue; }
    mediaDone = true;
    emu.send({ t: 'media', name: f.name, data: new Uint8Array(await f.arrayBuffer()) });
  }
  if (roms2.length) {
    await roms.addFiles(roms2);
    toast('ROM-Datei(en) übernommen. Der Emulator wurde zurückgesetzt.');
  }
}

emu.onMedia = (m: MediaMsg) => {
  const ext = extOf(m.name);
  if (!m.ok) {
    if (m.kind === MediaKind.G64) toast('G64 braucht eine 1541-ROM. Im ROM-Dialog laden (16 KB oder zwei 8-KB-Hälften).', 'error');
    else if (m.kind === MediaKind.Unknown) toast('Dateityp von "' + m.name + '" nicht erkannt. Unterstützt: PRG, P00, T64, D64, G64, CRT.', 'error');
    else if (m.kind === MediaKind.Crt) toast('Das Modul "' + m.name + '" wird nicht unterstützt oder ist beschädigt.', 'error');
    else toast('"' + m.name + '" konnte nicht gelesen werden. Die Datei ist beschädigt oder unvollständig.', 'error');
    return;
  }
  if (m.dir) {
    lastDir = { dir: m.dir, name: m.name };
    if (m.kind === MediaKind.D64 && !m.inserted) toast('Keine 1541-ROM geladen: Die Disk liegt nicht im Laufwerk. Im Verzeichnis kannst du Dateien direkt starten.', 'warn');
    else if (m.kind === MediaKind.D64) toast('Disk eingelegt. Datei im Verzeichnis anklicken oder LOAD "*",8,1 tippen.');
    diskDlg.open();
  } else if (m.kind === MediaKind.G64) toast('G64 eingelegt. LOAD "*",8,1 tippen.');
  else if (m.started) toast('Gestartet: ' + m.name + (ext === 'crt' ? ' (Modul)' : ''));
};

async function exportDisk(): Promise<void> {
  const r = await emu.exportDisk();
  if (!r.data) { toast('Die Disk konnte nicht exportiert werden. Ist eine Disk eingelegt?', 'error'); return; }
  download(r.name, r.data);
}

window.addEventListener('dragover', (e) => { e.preventDefault(); dropHint.hidden = false; });
window.addEventListener('dragleave', (e) => { if (e.relatedTarget === null) dropHint.hidden = true; });
window.addEventListener('drop', (e) => {
  e.preventDefault();
  dropHint.hidden = true;
  const f = Array.from(e.dataTransfer?.files ?? []);
  if (f.length) void handleFiles(f);
});

// ---------- Steuerung ----------
const mouseRefocus = (e: Event) => { if ((e as MouseEvent).detail > 0) focusStage(); };
function btn(label: string, fn: () => void, opts: { refocus?: boolean; title?: string } = {}): HTMLButtonElement {
  const b = h('button', { type: 'button', title: opts.title }, label);
  b.addEventListener('click', (e) => { fn(); if (opts.refocus !== false) mouseRefocus(e); });
  return b;
}

let paused = false;
function togglePause(): void { emu.send({ t: 'pause', on: !paused }); }
const pauseBtn = btn('Pause', togglePause);
pauseBtn.setAttribute('aria-pressed', 'false');
let warp = false;
const warpBtn = btn('Warp', () => { warp = !warp; warpBtn.setAttribute('aria-pressed', String(warp)); emu.send({ t: 'warp', on: warp }); }, { title: 'Ohne Tempobegrenzung laufen' });
warpBtn.setAttribute('aria-pressed', 'false');

const vol = slider('Lautstärke', settings.volume, (v) => { settings.volume = v; settings.muted = false; applyAudio(); persist(); });
const muteBtn = btn('Ton', () => { settings.muted = !settings.muted; applyAudio(); persist(); });
function applyAudio(): void {
  audio.setVolume(settings.volume, settings.muted);
  muteBtn.setAttribute('aria-pressed', String(!settings.muted));
  muteBtn.textContent = settings.muted ? 'Ton aus' : 'Ton';
  vol.value = String(settings.volume);
}

const portSel = h('select', { 'aria-label': 'Joystick-Port' }, h('option', { value: '1' }, 'Port 1'), h('option', { value: '2' }, 'Port 2'));
portSel.addEventListener('change', () => { setPort(parseInt(portSel.value, 10) as 1 | 2); mouseRefocus(new MouseEvent('click', { detail: 1 })); });
function setPort(p: 1 | 2): void { settings.joyPort = p; portSel.value = String(p); joyHub.setPort(p); persist(); }

const sidSel = h('select', { 'aria-label': 'SID-Modell' }, h('option', { value: '0' }, 'SID 6581'), h('option', { value: '1' }, 'SID 8580'));
sidSel.addEventListener('change', () => { settings.sid = parseInt(sidSel.value, 10) as 0 | 1; emu.send({ t: 'sid', model: settings.sid }); persist(); });
const driveChk = h('input', { type: 'checkbox', id: 'truedrive', checked: settings.trueDrive });
driveChk.addEventListener('change', () => { settings.trueDrive = driveChk.checked; emu.send({ t: 'drive', on: driveChk.checked }); persist(); });

const dbgBtn = btn('Debugger', () => { settings.debugOpen = !settings.debugOpen; applyDebug(); persist(); }, { refocus: false });
function applyDebug(): void {
  dbg.setVisible(settings.debugOpen);
  dbgBtn.setAttribute('aria-pressed', String(settings.debugOpen));
  work.classList.toggle('withdbg', settings.debugOpen);
  layout();
}
const touchBtn = btn('Tastatur', () => setKb(!touch.keyboardVisible), { refocus: false });
touchBtn.hidden = true;

const fsBtn = btn('Vollbild', () => {
  if (document.fullscreenElement) void document.exitFullscreen();
  else void stageWrap.requestFullscreen().catch(() => toast('Vollbild wird hier nicht erlaubt.', 'warn'));
});
document.addEventListener('fullscreenchange', () => { layout(); focusStage(); });

const bar = h('header', { class: 'bar', role: 'toolbar', 'aria-label': 'Steuerung' },
  h('span', { class: 'brand' }, 'C64'),
  h('div', { class: 'grp' }, btn('Laden', () => { void pickAndLoad(); }, { refocus: false, title: 'PRG, P00, T64, D64, G64, CRT' }), btn('Disk', () => diskDlg.open(), { refocus: false }), btn('Zustände', () => states.open(), { refocus: false })),
  h('div', { class: 'grp' }, btn('Reset', () => emu.send({ t: 'reset' }), { title: 'Hard-Reset' }), pauseBtn, warpBtn),
  h('div', { class: 'grp' }, muteBtn, vol),
  h('div', { class: 'grp' }, portSel, btn('Ports tauschen', () => setPort(settings.joyPort === 1 ? 2 : 1)), sidSel,
    h('span', { class: 'chk' }, driveChk, h('label', { for: 'truedrive' }, 'True Drive'))),
  h('div', { class: 'grp end' }, btn('Anzeige', displayDlgOpen, { refocus: false }), btn('ROMs', () => romDlg.open(), { refocus: false }),
    btn('Einstellungen', () => { buildSettingsDlg(); settingsDlg.open(); }, { refocus: false }), dbgBtn, touchBtn, fsBtn,
    btn('Hilfe', () => helpDlg.open(), { refocus: false })));

const stageWrap = h('div', { class: 'stagewrap' }, stage, touch.el);
const work = h('main', { class: 'work' }, stageWrap, dbg.el);
app.append(bar, work, toastBox);

// ---------- Darstellung, Layout ----------
function applyTheme(): void {
  if (settings.theme === 'auto') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = settings.theme;
}
function isTouchDevice(): boolean { return window.matchMedia('(pointer: coarse)').matches; }
function setKb(v: boolean): void { touch.setKeyboardVisible(v); touchBtn.setAttribute('aria-pressed', String(v)); layout(); }
function applyTouch(): void {
  const on = settings.touch === 'on' || (settings.touch === 'auto' && isTouchDevice());
  touch.setVisible(on);
  touchBtn.hidden = !on;
  if (on) setKb(window.matchMedia('(orientation: portrait)').matches);
  stageWrap.classList.toggle('hastouch', on);
  layout();
}
function layout(): void {
  const r = stage.getBoundingClientRect();
  display.resize(r.width, r.height);
}
new ResizeObserver(layout).observe(stage);
window.addEventListener('orientationchange', () => setTimeout(layout, 100));
window.matchMedia('(pointer: coarse)').addEventListener?.('change', applyTouch);
window.matchMedia('(orientation: portrait)').addEventListener?.('change', (e) => { if (!touch.el.hidden) setKb(e.matches); });

// ---------- Status ----------
emu.onStatus = (s) => {
  lastStatus = s;
  paused = s.paused;
  pauseBtn.textContent = s.paused ? 'Weiter' : 'Pause';
  pauseBtn.setAttribute('aria-pressed', String(s.paused));
  const st = s.st;
  badgeDrive.hidden = !(st[ST.DRIVE_ROM] === 1 && st[ST.DRIVE_ON] === 1);
  badgeDrive.classList.toggle('on', st[ST.LED] === 1);
  badgeDrive.classList.toggle('motor', st[ST.MOTOR] === 1);
  badgeDrive.title = st[ST.DISK] ? 'Disk eingelegt' + (s.dirty ? ' (verändert)' : '') : 'Keine Disk';
  badgeState.hidden = !(s.paused || s.warp);
  badgeState.textContent = s.stopped ? 'Haltepunkt' : s.paused ? 'Pausiert' : 'Warp';
  const needAudio = audio.workerPort !== null && !audio.running;
  badgeAudio.hidden = !needAudio;
  dbg.update(s);
  if (diskDlg.el.open) buildDisk();
};
emu.onNotice = (level, msg) => toast(msg, level);
emu.onFatal = (msg) => {
  overlay.hidden = false;
  overlay.replaceChildren(h('strong', {}, 'Der Emulator konnte nicht starten'), h('p', {}, msg),
    h('p', { class: 'hint' }, 'Zum Ausprobieren der Oberfläche: ', h('a', { href: '?mock=1' }, 'Test-Kern starten (?mock=1)')));
};
emu.onRomResult = (ok) => {
  for (const [k, v] of Object.entries(ok)) if (!v) toast('Der Kern hat die ROM "' + k + '" abgelehnt. Größe und Inhalt im ROM-Dialog prüfen.', 'error');
};

// ---------- Frames ----------
let pending: ArrayBuffer | null = null;
emu.onFrame = (buf) => {
  if (pending) emu.recycle(pending);
  pending = buf;
};
let padLast = 0;
function frameLoop(): void {
  if (pending) {
    display.setFrame(new Uint8Array(pending));
    emu.recycle(pending);
    pending = null;
  }
  display.render();
  const gp = readGamepad();
  if (gp !== null || padLast !== 0) { padLast = gp ?? 0; joyHub.set('pad', padLast); }
  requestAnimationFrame(frameLoop);
}

// ---------- Ton erst nach Geste ----------
function gesture(): void {
  void audio.resume().then(() => {
    if (audio.running) {
      for (const ev of ['pointerdown', 'keydown', 'touchend'] as const) window.removeEventListener(ev, gesture, true);
      badgeAudio.hidden = true;
    }
  });
}
for (const ev of ['pointerdown', 'keydown', 'touchend'] as const) window.addEventListener(ev, gesture, true);
badgeAudio.addEventListener('click', gesture);

// ---------- Start ----------
async function start(): Promise<void> {
  applyTheme();
  portSel.value = String(settings.joyPort);
  joyHub.setPort(settings.joyPort);
  sidSel.value = String(settings.sid);
  applyAudio();
  applyDisplay();
  applyTouch();
  applyDebug();
  layout();
  focusStage();
  requestAnimationFrame(frameLoop);

  await Promise.all([audio.prepare(), roms.load(MOCK)]);
  audio.setVolume(settings.volume, settings.muted);
  if (audio.error) toast('Kein Ton: ' + audio.error, 'warn');
  if (roms.bundledError) toast(roms.bundledError, 'error');
  if (roms.storageError) toast(roms.storageError, 'warn');
  const { set, notes } = roms.resolve();
  for (const n of notes) toast(n, 'warn');
  emu.onReady = (mock) => {
    if (mock) toast('Test-Kern aktiv (?mock=1): Testbild und Ton, keine echte Emulation.', 'info', 7000);
    if (display.mode === 'canvas2d') toast('WebGL2 fehlt. Es wird die einfache Darstellung benutzt.', 'warn');
  };
  emu.init({
    wasmUrl: new URL('c64.wasm', document.baseURI).href,
    mock: MOCK,
    sampleRate: audio.sampleRate,
    roms: set,
    sid: settings.sid,
    drive: settings.trueDrive,
    port: audio.workerPort,
  });
}
void start();

declare global { interface Window { __c64?: unknown } }
window.__c64 = { emu, display, settings, kbd, matrix, joyHub, dbg, audio };
