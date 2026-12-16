// Speicherstände: 8 Plätze in IndexedDB, Export/Import als Datei.

import type { Display } from './display';
import type { Emu } from './emu';
import { kvDel, kvGet, kvPut } from './settings';
import { dialog, download, h, pickFiles, toast, type Dlg } from './ui';

interface SlotData { time: number; thumb: string | null; data: Uint8Array }

export const SLOTS = 8;

export class SaveStates {
  private dlg: Dlg;
  quickSlot = 1;
  constructor(private emu: Emu, private display: Display) {
    this.dlg = dialog('Zustände', 'dlg-states', () => { void this.render(); });
  }
  open(): void { this.dlg.open(); }

  async save(slot: number): Promise<boolean> {
    const data = await this.emu.saveSnapshot();
    if (!data) { toast('Der Zustand konnte nicht gespeichert werden. Der Kern liefert keine Daten.', 'error'); return false; }
    const rec: SlotData = { time: Date.now(), thumb: this.display.thumbnail(), data };
    try {
      await kvPut('states', slot, rec);
    } catch (e) {
      toast('Speichern fehlgeschlagen: ' + (e instanceof Error ? e.message : '') + ' Tipp: Zustand stattdessen als Datei exportieren.', 'error');
      return false;
    }
    toast('Zustand ' + slot + ' gespeichert.');
    return true;
  }

  async load(slot: number): Promise<boolean> {
    let rec: SlotData | undefined;
    try { rec = await kvGet<SlotData>('states', slot); } catch (e) {
      toast('Laden fehlgeschlagen: ' + (e instanceof Error ? e.message : ''), 'error');
      return false;
    }
    if (!rec) { toast('Platz ' + slot + ' ist leer.', 'warn'); return false; }
    this.emu.send({ t: 'snapLoad', data: rec.data });
    return true;
  }

  async exportFile(): Promise<void> {
    const data = await this.emu.saveSnapshot();
    if (!data) { toast('Nichts zu exportieren: der Kern liefert keinen Zustand.', 'error'); return; }
    const d = new Date();
    const p = (n: number) => String(n).padStart(2, '0');
    download(`c64-${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}.c64s`, data);
  }

  async importFile(file?: File): Promise<void> {
    const f = file ?? (await pickFiles('.c64s', false))[0];
    if (!f) return;
    this.emu.send({ t: 'snapLoad', data: new Uint8Array(await f.arrayBuffer()) });
  }

  private async render(): Promise<void> {
    const b = this.dlg.body;
    b.replaceChildren();
    b.append(h('p', { class: 'hint' }, 'Zustände liegen nur in diesem Browser. Schnellspeichern: F9, Schnellladen: F10 (Platz ' + this.quickSlot + ').'));
    const grid = h('div', { class: 'slots' });
    for (let s = 1; s <= SLOTS; s++) {
      let rec: SlotData | undefined;
      try { rec = await kvGet<SlotData>('states', s); } catch { rec = undefined; }
      const thumb = rec?.thumb ? h('img', { src: rec.thumb, alt: 'Vorschau Platz ' + s, width: 192, height: 136 }) : h('div', { class: 'empty' }, 'leer');
      const when = rec ? new Date(rec.time).toLocaleString('de-DE', { dateStyle: 'short', timeStyle: 'medium' }) : '';
      grid.append(h('div', { class: 'slot' },
        thumb,
        h('div', { class: 'slot-h' }, h('strong', {}, 'Platz ' + s), h('small', {}, when)),
        h('div', { class: 'slot-b' },
          h('button', { type: 'button', onclick: () => { void this.save(s).then(() => this.render()); } }, 'Speichern'),
          h('button', { type: 'button', disabled: !rec, onclick: () => { void this.load(s).then((ok) => { if (ok) this.dlg.close(); }); } }, 'Laden'),
          h('button', { type: 'button', disabled: !rec, 'aria-label': 'Platz ' + s + ' löschen', onclick: () => { void kvDel('states', s).then(() => this.render()); } }, 'Löschen'))));
    }
    b.append(grid);
    b.append(h('div', { class: 'row' },
      h('button', { type: 'button', onclick: () => { void this.exportFile(); } }, 'Aktuellen Zustand als Datei sichern'),
      h('button', { type: 'button', onclick: () => { void this.importFile().then(() => this.dlg.close()); } }, 'Zustand aus Datei laden')));
  }
}
