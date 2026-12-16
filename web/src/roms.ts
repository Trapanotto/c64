// ROM-Verwaltung: freie ROMs aus dem Paket, eigene ROMs nur in IndexedDB.

import type { RomSet } from './protocol';
import { kvDel, kvGet, kvPut } from './settings';
import { dialog, h, pickFiles, toast, type Dlg } from './ui';

export type Slot = 'basic' | 'kernal' | 'chargen' | 'drive';
type Piece = Slot | 'drive-lo' | 'drive-hi';
interface Stored { name: string; data: Uint8Array }

const SLOT_INFO: Record<Slot, { label: string; size: string }> = {
  basic: { label: 'BASIC', size: '8 KB' },
  kernal: { label: 'KERNAL', size: '8 KB' },
  chargen: { label: 'Zeichensatz', size: '4 KB' },
  drive: { label: '1541-Laufwerk', size: '16 KB' },
};

export function classify(name: string, d: Uint8Array): Piece | null {
  const n = d.length;
  if (n === 16384) return 'drive';
  if (n === 4096) return 'chargen';
  if (n !== 8192) return null;
  const v = d[0x1ffc] | (d[0x1ffd] << 8);
  const ln = name.toLowerCase();
  if (v === 0xeaa0) return 'drive-hi';
  if (/1541|1540|dos|325302|901229|c000|e000|drive|floppy/.test(ln) && !/basic|kernal/.test(ln)) {
    return v >= 0xe000 ? 'drive-hi' : 'drive-lo';
  }
  return v >= 0xe000 && v <= 0xffff ? 'kernal' : 'basic';
}

const BUNDLED: Record<string, string> = {
  basic: 'roms/open/basic_generic.rom',
  kernal: 'roms/open/kernal_generic.rom',
  chargen: 'roms/open/chargen_openroms.rom',
};

export class RomManager {
  bundled: RomSet = {};
  bundledError: string | null = null;
  own: Partial<Record<Slot, Stored>> = {};
  private halves: { lo?: Stored; hi?: Stored } = {};
  storageError: string | null = null;
  onChange: () => void = () => {};
  private refreshUi: (() => void) | null = null;

  async load(skipBundled: boolean): Promise<void> {
    try {
      for (const s of ['basic', 'kernal', 'chargen', 'drive'] as Slot[]) {
        const v = await kvGet<Stored>('roms', s);
        if (v && v.data instanceof Uint8Array) this.own[s] = v;
      }
    } catch (e) {
      this.storageError = e instanceof Error ? e.message : String(e);
    }
    if (skipBundled) {
      // Mock-Kern: Platzhalter in passender Größe
      this.bundled = { basic: new Uint8Array(8192), kernal: new Uint8Array(8192), chargen: new Uint8Array(4096) };
      return;
    }
    try {
      for (const [k, path] of Object.entries(BUNDLED)) {
        const r = await fetch(new URL(path, document.baseURI).href);
        const buf = r.ok ? new Uint8Array(await r.arrayBuffer()) : null;
        const want = k === 'chargen' ? 4096 : 8192;
        if (!buf || buf.length !== want) throw new Error(path);
        (this.bundled as Record<string, Uint8Array>)[k] = buf;
      }
    } catch (e) {
      this.bundledError = 'Die mitgelieferten ROMs fehlen (' + (e instanceof Error ? e.message : '') + '). Bitte "npm run wasm" ausführen oder eigene ROMs im ROM-Dialog laden.';
    }
  }

  /** Welche ROMs tatsächlich benutzt werden, plus Hinweise. */
  resolve(): { set: RomSet; notes: string[]; pairOwn: boolean } {
    const notes: string[] = [];
    const set: RomSet = {};
    const b = this.own.basic;
    const k = this.own.kernal;
    const pairOwn = !!(b && k);
    if (pairOwn) {
      set.basic = b!.data;
      set.kernal = k!.data;
    } else {
      set.basic = this.bundled.basic;
      set.kernal = this.bundled.kernal;
      if (b || k) {
        notes.push('Nur ' + (b ? 'BASIC' : 'KERNAL') + ' wurde geladen. Die freien ROMs gehören als Paar zusammen, deshalb gilt weiter das freie Paar. Zum Wechseln beide eigenen ROMs (BASIC und KERNAL) laden.');
      }
    }
    set.chargen = this.own.chargen?.data ?? this.bundled.chargen;
    if (this.own.drive) set.drive = this.own.drive.data;
    return { set, notes, pairOwn };
  }

  private async put(slot: Slot, st: Stored): Promise<void> {
    this.own[slot] = st;
    try { await kvPut('roms', slot, st); } catch (e) {
      toast('ROM konnte nicht gespeichert werden und gilt nur bis zum Schließen: ' + (e instanceof Error ? e.message : ''), 'warn');
    }
  }

  async addFiles(files: File[]): Promise<void> {
    const items: { name: string; data: Uint8Array; piece: Piece | null }[] = [];
    for (const f of files) {
      const data = new Uint8Array(await f.arrayBuffer());
      items.push({ name: f.name, data, piece: classify(f.name, data) });
    }
    // 1541-Hälfte ohne Namenshinweis: eine einzelne 8K-"BASIC"-Datei neben einer oberen Hälfte
    if (items.some((i) => i.piece === 'drive-hi') && !items.some((i) => i.piece === 'drive-lo')) {
      const cand = items.filter((i) => i.piece === 'basic');
      if (cand.length === 1) cand[0].piece = 'drive-lo';
    }
    let changed = false;
    for (const it of items) {
      if (!it.piece) {
        toast('"' + it.name + '": Unbekannte Größe (' + it.data.length + ' Bytes). Erwartet: 8192 (BASIC/KERNAL), 4096 (Zeichensatz), 16384 (1541) oder zwei 8192-Hälften.', 'error');
        continue;
      }
      if (it.piece === 'drive-lo' || it.piece === 'drive-hi') {
        const st = { name: it.name, data: it.data };
        if (it.piece === 'drive-lo') this.halves.lo = st; else this.halves.hi = st;
        if (this.halves.lo && this.halves.hi) {
          const d = new Uint8Array(16384);
          d.set(this.halves.lo.data, 0);
          d.set(this.halves.hi.data, 8192);
          await this.put('drive', { name: this.halves.lo.name + ' + ' + this.halves.hi.name, data: d });
          this.halves = {};
          changed = true;
        } else {
          toast('1541-Hälfte "' + it.name + '" gemerkt. Es fehlt noch die ' + (it.piece === 'drive-lo' ? 'obere' : 'untere') + ' Hälfte.', 'info');
        }
        continue;
      }
      await this.put(it.piece, { name: it.name, data: it.data });
      changed = true;
    }
    if (changed) this.onChange();
    this.refreshUi?.();
  }

  async remove(slot: Slot): Promise<void> {
    delete this.own[slot];
    if (slot === 'drive') this.halves = {};
    try { await kvDel('roms', slot); } catch { /* nichts zu löschen */ }
    this.onChange();
    this.refreshUi?.();
  }

  /** Dialog bauen. */
  dialog(): Dlg {
    const dlg = dialog('ROM-Dateien', 'dlg-rom', () => render());
    const render = () => {
      const { notes, pairOwn } = this.resolve();
      const b = dlg.body;
      b.replaceChildren();
      b.append(h('p', { class: 'hint' }, 'Standard sind die mitgelieferten freien ROMs. Eigene ROMs bleiben nur in diesem Browser gespeichert und werden nie hochgeladen.'));
      if (this.bundledError) b.append(h('p', { class: 'warn' }, this.bundledError));
      if (this.storageError) b.append(h('p', { class: 'warn' }, this.storageError));
      const list = h('ul', { class: 'romlist' });
      for (const s of ['basic', 'kernal', 'chargen', 'drive'] as Slot[]) {
        const own = this.own[s];
        let status: string;
        if (s === 'drive') status = own ? 'Eigene: ' + own.name : 'Keine (Laufwerk bleibt aus)';
        else if ((s === 'basic' || s === 'kernal') && !pairOwn) status = own ? 'Geladen: ' + own.name + ' (inaktiv, Partner fehlt)' : 'Frei (mitgeliefert)';
        else status = own ? 'Eigene: ' + own.name : 'Frei (mitgeliefert)';
        list.append(h('li', {},
          h('span', { class: 'rl-name' }, SLOT_INFO[s].label, h('small', {}, ' ' + SLOT_INFO[s].size)),
          h('span', { class: 'rl-state' }, status),
          own ? h('button', { type: 'button', onclick: () => { void this.remove(s).then(render); } }, 'Entfernen') : null));
      }
      b.append(list);
      for (const n of notes) b.append(h('p', { class: 'warn' }, n));
      const drop = h('div', { class: 'drop', tabindex: '0', role: 'button', 'aria-label': 'ROM-Dateien auswählen oder hierher ziehen' },
        'ROM-Dateien hierher ziehen oder klicken. Erkennung nach Größe: 8 KB KERNAL oder BASIC, 4 KB Zeichensatz, 16 KB oder zwei 8-KB-Hälften für die 1541.');
      const pick = async () => { const f = await pickFiles('.rom,.bin,.318004-01,.901227-03', true); if (f.length) { await this.addFiles(f); render(); } };
      drop.addEventListener('click', () => { void pick(); });
      drop.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); void pick(); } });
      drop.addEventListener('dragover', (e) => { e.preventDefault(); drop.classList.add('over'); });
      drop.addEventListener('dragleave', () => drop.classList.remove('over'));
      drop.addEventListener('drop', (e) => {
        e.preventDefault(); e.stopPropagation(); drop.classList.remove('over');
        const f = Array.from(e.dataTransfer?.files ?? []);
        if (f.length) void this.addFiles(f).then(render);
      });
      b.append(drop);
      b.append(h('p', { class: 'hint' }, 'Nach jeder Änderung wird der Emulator zurückgesetzt. BASIC und KERNAL werden nur gemeinsam getauscht.'));
    };
    this.refreshUi = () => { if (dlg.el.open) render(); };
    return dlg;
  }
}
