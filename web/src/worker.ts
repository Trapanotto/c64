// Emulator-Worker: führt den Kern aus, verteilt Bilder und Ton, regelt das Tempo.

import { MediaKind, RomKind, ST, loadWasmCore, type CoreApi } from './core';
import { MockCore } from './mock-core';
import { FRAME_MS, type DirInfo, type DisasmLine, type FromWorker, type RomSet, type ToWorker } from './protocol';

const ctx = self as unknown as {
  postMessage(m: FromWorker, t?: Transferable[]): void;
  onmessage: ((e: MessageEvent<ToWorker>) => void) | null;
};

let core: CoreApi | null = null;
let sampleRate = 48000;
const pool: ArrayBuffer[] = [];
let paused = false;
let warp = false;
let stopped = false; // Haltepunkt erreicht
let audioPort: MessagePort | null = null;
let lastFill = { at: -1e9, fill: 0, rx: 0 };
let tx = 0;
let nextAt = 0;
let lastStatusAt = 0;
let timer: ReturnType<typeof setTimeout> | undefined;
let media: { kind: number; data: Uint8Array } | null = null;
let diskKind = '';
let lastFrameSamples = 0;
const yieldChan = new MessageChannel();
let yieldWait: (() => void) | null = null;
yieldChan.port1.onmessage = () => { const f = yieldWait; yieldWait = null; if (f) f(); };

const post = (m: FromWorker, t?: Transferable[]) => ctx.postMessage(m, t);
const notice = (level: 'info' | 'warn' | 'error', msg: string) => post({ t: 'notice', level, msg });

function audioActive(now: number): boolean {
  return audioPort !== null && now - lastFill.at < 250;
}

function sendStatus(): void {
  if (!core) return;
  const st = core.status();
  post({ t: 'status', st, paused, warp, dirty: core.diskDirty(), diskKind, stopped }, [st.buffer]);
  lastStatusAt = performance.now();
}

/** Ein Bild rechnen, Bild und Ton weitergeben. Rückgabe: false bei Haltepunkt. */
function runOne(): boolean {
  const c = core!;
  const r = c.runFrame();
  // Ton
  const a = c.audio();
  lastFrameSamples = a.length;
  if (a.length > 0) {
    if (audioPort !== null && !warp && audioActive(performance.now())) {
      const s = new Float32Array(a);
      tx += s.length;
      audioPort.postMessage({ samples: s }, [s.buffer]);
    }
    c.audioClear();
  }
  if (r === 0) {
    paused = true;
    stopped = true;
    sendStatus();
    return false;
  }
  const buf = pool.pop();
  if (buf) {
    new Uint8Array(buf).set(c.frame());
    post({ t: 'frame', buf }, [buf]);
  }
  return true;
}

function schedule(ms: number): void {
  clearTimeout(timer);
  timer = setTimeout(pump, Math.max(0, ms));
}

function pump(): void {
  if (!core) return;
  const now = performance.now();
  if (paused) {
    nextAt = now;
    schedule(30);
    return;
  }
  if (warp) {
    const end = now + 12;
    while (performance.now() < end && !paused) {
      if (!runOne()) break;
    }
    if (performance.now() - lastStatusAt > 100) sendStatus();
    yieldWait = pump;
    yieldChan.port2.postMessage(0);
    return;
  }
  if (audioActive(now)) {
    nextAt = now;
    if (now - lastStatusAt > 100) sendStatus();
    schedule(10);
    return;
  }
  // Ohne Ton: fester Takt, nach Pausen kein Aufholen
  if (now >= nextAt) {
    if (now - nextAt > 100) nextAt = now;
    runOne();
    nextAt += FRAME_MS;
  }
  if (now - lastStatusAt > 100) sendStatus();
  schedule(Math.min(nextAt - performance.now(), 8));
}

function onFill(fill: number, rx: number): void {
  const now = performance.now();
  lastFill = { at: now, fill, rx };
  if (!core || paused || warp) return;
  let est = fill + (tx - rx);
  const target = sampleRate * 0.06;
  let n = 0;
  while (est < target && n < 2) {
    if (!runOne()) return;
    est += lastFrameSamples || sampleRate / 50.12;
    n++;
  }
}

function applyRoms(roms: RomSet): Record<string, boolean> {
  const c = core!;
  const ok: Record<string, boolean> = {};
  if (roms.basic) ok.basic = c.setRom(RomKind.Basic, roms.basic);
  if (roms.kernal) ok.kernal = c.setRom(RomKind.Kernal, roms.kernal);
  if (roms.chargen) ok.chargen = c.setRom(RomKind.Chargen, roms.chargen);
  if (roms.drive) ok.drive = c.setRom(RomKind.Drive, roms.drive);
  return ok;
}

function hasDriveRom(): boolean {
  return core!.status()[ST.DRIVE_ROM] === 1;
}

function onMedia(name: string, data: Uint8Array): void {
  const c = core!;
  const kind = c.mediaDetect(name, data);
  const reply = (ok: boolean, extra: Partial<Extract<FromWorker, { t: 'media' }>> = {}) =>
    post({ t: 'media', kind, name, ok, ...extra });
  switch (kind) {
    case MediaKind.Prg:
    case MediaKind.P00: {
      const ok = c.mediaRun(kind, data, 0);
      if (ok) { paused = false; stopped = false; }
      reply(ok, { started: ok });
      break;
    }
    case MediaKind.T64: {
      const dir = c.mediaDir(kind, data);
      if (!dir || dir.entries.length === 0) { reply(false); break; }
      media = { kind, data };
      if (dir.entries.length === 1) {
        const ok = c.mediaRun(kind, data, dir.entries[0].index);
        paused = false; stopped = false;
        reply(ok, { started: ok });
      } else reply(true, { dir });
      break;
    }
    case MediaKind.D64:
    case MediaKind.G64: {
      let inserted = false;
      if (hasDriveRom()) {
        inserted = c.diskInsert(data);
        if (inserted) diskKind = kind === MediaKind.G64 ? 'g64' : 'd64';
      }
      let dir: DirInfo | null = null;
      if (kind === MediaKind.D64) {
        dir = c.mediaDir(kind, data);
        media = { kind, data };
      }
      if (kind === MediaKind.G64 && !inserted) { reply(false, { inserted: false }); break; }
      if (kind === MediaKind.D64 && !dir && !inserted) { reply(false); break; }
      reply(true, { dir, inserted });
      break;
    }
    case MediaKind.Crt: {
      const ok = c.cartInsert(data);
      if (ok) { paused = false; stopped = false; }
      reply(ok, { started: ok });
      break;
    }
    default:
      reply(false);
  }
  sendStatus();
}

function onRun(index: number): void {
  if (!core || !media) return;
  const c = core;
  const ok = c.mediaRun(media.kind, media.data, index);
  if (ok) {
    paused = false; stopped = false;
    if (media.kind === MediaKind.D64 && hasDriveRom() && c.status()[ST.DISK] !== 1) {
      if (c.diskInsert(media.data)) diskKind = 'd64';
    }
  } else notice('error', 'Die Datei konnte nicht gestartet werden. Das Medium ist eventuell beschädigt.');
  sendStatus();
}

function parseDisasm(text: string): DisasmLine[] {
  const out: DisasmLine[] = [];
  for (const ln of text.split('\n')) {
    if (!ln) continue;
    const p = ln.split('\t');
    out.push({ addr: parseInt(p[0], 16) & 0xffff, bytes: p[1] ?? '', text: p[2] ?? '' });
  }
  return out;
}

function around(space: number, pc: number, after: number): DisasmLine[] {
  const c = core!;
  for (let back = 24; back >= 0; back--) {
    const start = (pc - back) & 0xffff;
    const lines = parseDisasm(c.disasm(space, start, back + after + 1).text);
    const i = lines.findIndex((l) => l.addr === pc);
    if (i >= 0) {
      const from = Math.max(0, i - 8);
      return lines.slice(from, i + after + 1);
    }
  }
  return parseDisasm(c.disasm(space, pc, after + 1).text);
}

function step(what: 'insn' | 'cycle' | 'frame'): void {
  const c = core!;
  paused = true;
  stopped = false;
  if (what === 'insn') c.step();
  else if (what === 'cycle') c.runCycles(1);
  else {
    runOne();
    paused = true;
  }
  c.audioClear();
  if (what !== 'frame') {
    const buf = pool.pop();
    if (buf) { new Uint8Array(buf).set(c.frame()); post({ t: 'frame', buf }, [buf]); }
  }
  sendStatus();
}

async function init(m: Extract<ToWorker, { t: 'init' }>): Promise<void> {
  try {
    sampleRate = m.sampleRate;
    for (const b of m.buffers) pool.push(b);
    core = m.mock ? new MockCore() : await loadWasmCore(m.wasmUrl);
    core.init(sampleRate);
    core.setSidModel(m.sid);
    const ok = applyRoms(m.roms);
    core.driveEnable(m.drive);
    core.reset();
    for (const [k, v] of Object.entries(ok)) if (!v) notice('error', 'ROM "' + k + '" wurde vom Kern abgelehnt (falsche Größe?). Im ROM-Dialog prüfen.');
    post({ t: 'ready', mock: core.isMock });
    nextAt = performance.now();
    pump();
  } catch (e) {
    post({ t: 'fatal', msg: e instanceof Error ? e.message : String(e) });
  }
}

ctx.onmessage = (ev) => {
  const m = ev.data;
  if (m.t === 'init') { void init(m); return; }
  if (m.t === 'audioPort') {
    audioPort = m.port;
    m.port.onmessage = (e: MessageEvent<{ fill: number; rx: number }>) => onFill(e.data.fill, e.data.rx);
    return;
  }
  if (m.t === 'recycle') { if (pool.length < 8) pool.push(m.buf); return; }
  const c = core;
  if (!c) return;
  switch (m.t) {
    case 'roms': {
      const ok = applyRoms(m.roms);
      c.reset();
      post({ t: 'romResult', ok });
      sendStatus();
      break;
    }
    case 'reset': c.reset(); stopped = false; sendStatus(); break;
    case 'pause': paused = m.on; if (!m.on) { stopped = false; nextAt = performance.now(); } sendStatus(); break;
    case 'warp': warp = m.on; nextAt = performance.now(); c.audioClear(); sendStatus(); break;
    case 'key': c.key(m.row, m.col, m.down); break;
    case 'restore': c.restore(m.down); break;
    case 'joy': c.joystick(m.port, m.bits); break;
    case 'sid': c.setSidModel(m.model); break;
    case 'drive': c.driveEnable(m.on); sendStatus(); break;
    case 'media': onMedia(m.name, m.data); break;
    case 'run': onRun(m.index); break;
    case 'diskEject': c.diskEject(); diskKind = ''; sendStatus(); break;
    case 'cartEject': c.cartEject(); sendStatus(); break;
    case 'writeProtect': c.diskWriteProtect(m.on); break;
    case 'diskExport': {
      const d = c.diskExport(diskKind === 'g64');
      post({ t: 'file', id: m.id, name: diskKind === 'g64' ? 'disk.g64' : 'disk.d64', data: d });
      break;
    }
    case 'snapSave': post({ t: 'file', id: m.id, name: 'zustand.c64s', data: c.snapshotSave() }); break;
    case 'snapLoad': {
      const ok = c.snapshotLoad(m.data);
      if (ok) { stopped = false; notice('info', 'Zustand geladen.'); }
      else notice('error', 'Dieser Zustand passt nicht zu diesem Emulator (andere Version oder keine Zustandsdatei).');
      sendStatus();
      break;
    }
    case 'step': step(m.what); break;
    case 'bp':
      if (m.op === 'add') c.bpAdd(m.addr); else if (m.op === 'remove') c.bpRemove(m.addr); else c.bpClear();
      break;
    case 'poke': c.poke(m.space, m.addr, m.val); break;
    case 'setReg': c.setReg(m.which, m.val); sendStatus(); break;
    case 'req':
      if (m.op === 'mem') {
        const d = new Uint8Array(m.len);
        for (let i = 0; i < m.len; i++) d[i] = c.peek(m.space, m.addr + i);
        post({ t: 'res', id: m.id, data: d }, [d.buffer]);
      } else {
        post({ t: 'res', id: m.id, lines: around(m.space, m.pc, m.after) });
      }
      break;
  }
};

