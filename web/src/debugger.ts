// Debugger-Panel: Register, Disassembler, Haltepunkte, Hex-Speicheransicht.

import { ST } from './core';
import type { Emu, StatusMsg } from './emu';
import type { DisasmLine } from './protocol';
import { h, hex } from './ui';

const FLAGS = [['N', 7], ['V', 6], ['-', 5], ['B', 4], ['D', 3], ['I', 2], ['Z', 1], ['C', 0]] as const;
const ROWS = 16;

export class Debugger {
  readonly el: HTMLElement;
  private emu: Emu;
  private dev = 0; // 0 = C64, 1 = 1541
  private status: StatusMsg | null = null;
  private visible = false;
  private bps = new Set<number>();

  private regIn: Record<string, HTMLInputElement> = {};
  private flagEl: HTMLElement[] = [];
  private info = h('div', { class: 'dbg-info', 'aria-live': 'off' });
  private disEl = h('div', { class: 'dis', role: 'listbox', 'aria-label': 'Disassembler' });
  private btnPause = h('button', { type: 'button' }, 'Pause');
  private stepBtns: HTMLButtonElement[] = [];
  private devSel = h('select', { 'aria-label': 'Gerät' }, h('option', { value: '0' }, 'C64'), h('option', { value: '1' }, '1541'));
  private spaceSel = h('select', { 'aria-label': 'Speichersicht' },
    h('option', { value: '0' }, 'CPU-Sicht'), h('option', { value: '1' }, 'RAM'));
  private addrIn = h('input', { type: 'text', value: '0000', size: 5, maxlength: 4, 'aria-label': 'Adresse (hex)', class: 'mono' });
  private cells: HTMLElement[] = [];
  private cellVals = new Uint8Array(ROWS * 16);
  private rowLabels: HTMLElement[] = [];
  private memAddr = 0;
  private followPc = false;
  private editing: HTMLInputElement | null = null;

  private lastPc = -1;
  private lastDisAt = 0;
  private lastDev = -1;
  private disBusy = false;
  private memBusy = false;
  private lastMemAt = 0;
  private lines: DisasmLine[] = [];

  constructor(emu: Emu) {
    this.emu = emu;
    this.el = h('aside', { class: 'dbg', 'aria-label': 'Debugger', hidden: true });
    this.build();
  }

  private build(): void {
    const mkStep = (label: string, what: 'insn' | 'cycle' | 'frame', tip: string) => {
      const b = h('button', { type: 'button', title: tip, onclick: () => this.emu.send({ t: 'step', what }) }, label);
      this.stepBtns.push(b);
      return b;
    };
    this.btnPause.addEventListener('click', () => this.emu.send({ t: 'pause', on: !(this.status?.paused ?? false) }));
    this.devSel.addEventListener('change', () => {
      this.dev = parseInt(this.devSel.value, 10);
      this.spaceSel.replaceChildren(
        ...(this.dev === 0
          ? [h('option', { value: '0' }, 'CPU-Sicht'), h('option', { value: '1' }, 'RAM')]
          : [h('option', { value: '2' }, '1541-Speicher')]));
      this.lastPc = -1;
      this.followPc = this.dev === 1;
      this.refresh(true);
      for (const b of this.stepBtns) b.disabled = this.dev === 1;
    });
    this.spaceSel.addEventListener('change', () => this.refreshMem(true));

    const regs = h('div', { class: 'regs' });
    const mkReg = (id: string, label: string, size: number, which: number) => {
      const i = h('input', { type: 'text', class: 'mono', size: size + 1, maxlength: size, 'aria-label': 'Register ' + label, value: '0'.repeat(size) });
      i.addEventListener('change', () => {
        const v = parseInt(i.value, 16);
        if (!Number.isNaN(v) && this.dev === 0) this.emu.send({ t: 'setReg', which, val: v });
      });
      this.regIn[id] = i;
      regs.append(h('label', {}, h('span', {}, label), i));
    };
    mkReg('pc', 'PC', 4, 0); mkReg('a', 'A', 2, 1); mkReg('x', 'X', 2, 2); mkReg('y', 'Y', 2, 3); mkReg('sp', 'SP', 2, 4);
    const flags = h('div', { class: 'flags', role: 'group', 'aria-label': 'Flags' });
    for (const [n] of FLAGS) {
      const f = h('span', { class: 'flag' }, n);
      this.flagEl.push(f);
      flags.append(f);
    }

    const memHead = h('div', { class: 'row' }, this.spaceSel, this.addrIn,
      h('button', { type: 'button', 'aria-label': 'Eine Seite zurück', onclick: () => this.gotoMem(this.memAddr - 0x100) }, '−'),
      h('button', { type: 'button', 'aria-label': 'Eine Seite vor', onclick: () => this.gotoMem(this.memAddr + 0x100) }, '+'),
      h('button', { type: 'button', onclick: () => { this.followPc = !this.followPc; this.refreshMem(true); } }, 'PC folgen'));
    this.addrIn.addEventListener('change', () => {
      const v = parseInt(this.addrIn.value, 16);
      if (!Number.isNaN(v)) this.gotoMem(v);
    });
    const hexEl = h('div', { class: 'hex', role: 'grid', 'aria-label': 'Speicher, Klick zum Ändern' });
    for (let r = 0; r < ROWS; r++) {
      const lab = h('span', { class: 'ha' }, '0000');
      this.rowLabels.push(lab);
      const row = h('div', { class: 'hr', role: 'row' }, lab);
      for (let c = 0; c < 16; c++) {
        const cell = h('span', { class: 'hb', role: 'gridcell', tabindex: '0' }, '00');
        const idx = r * 16 + c;
        cell.addEventListener('click', () => this.edit(idx));
        cell.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); this.edit(idx); } });
        this.cells.push(cell);
        row.append(cell);
      }
      hexEl.append(row);
    }

    this.el.append(
      h('div', { class: 'dbg-h' }, h('strong', {}, 'Debugger'), this.devSel),
      h('div', { class: 'row' }, this.btnPause,
        mkStep('Schritt', 'insn', 'Eine Instruktion'), mkStep('Zyklus', 'cycle', 'Einen Taktzyklus'), mkStep('Bild', 'frame', 'Ein Bild')),
      regs, flags, this.info,
      h('div', { class: 'sec' }, 'Disassembler ', h('small', {}, '(Klick = Haltepunkt)')),
      this.disEl,
      h('div', { class: 'sec' }, 'Speicher'),
      memHead, hexEl);
    this.addrIn.addEventListener('focus', () => { this.followPc = false; });
  }

  setVisible(v: boolean): void {
    this.visible = v;
    this.el.hidden = !v;
    if (v) this.refresh(true);
  }

  private gotoMem(a: number): void {
    this.memAddr = a & 0xffff;
    this.followPc = false;
    this.addrIn.value = hex(this.memAddr, 4);
    this.refreshMem(true);
  }

  private edit(idx: number): void {
    if (this.editing) return;
    if (this.dev !== 0) return; // 1541-Speicher ist nur lesbar
    const cell = this.cells[idx];
    const inp = h('input', { type: 'text', class: 'mono hedit', maxlength: 2, size: 2, 'aria-label': 'Wert (hex)', value: cell.textContent ?? '' });
    this.editing = inp;
    cell.replaceChildren(inp);
    inp.focus();
    inp.select();
    const space = parseInt(this.spaceSel.value, 10);
    const done = (commit: boolean) => {
      if (this.editing !== inp) return;
      this.editing = null;
      const v = parseInt(inp.value, 16);
      cell.textContent = hex(this.cellVals[idx], 2);
      if (commit && !Number.isNaN(v)) {
        const addr = (this.memAddr + idx) & 0xffff;
        this.emu.send({ t: 'poke', space, addr, val: v & 0xff });
        this.cellVals[idx] = v & 0xff;
        cell.textContent = hex(v & 0xff, 2);
        cell.focus();
        setTimeout(() => this.refreshMem(true), 30);
      }
    };
    inp.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Enter') { e.preventDefault(); done(true); }
      else if (e.key === 'Escape') { e.preventDefault(); done(false); }
    });
    inp.addEventListener('blur', () => done(false));
  }

  /** Breakpoints aus dem Panel (Adressen) */
  private toggleBp(addr: number): void {
    if (this.dev !== 0) return;
    if (this.bps.has(addr)) { this.bps.delete(addr); this.emu.send({ t: 'bp', op: 'remove', addr }); }
    else { this.bps.add(addr); this.emu.send({ t: 'bp', op: 'add', addr }); }
    this.paintDis();
  }

  update(s: StatusMsg): void {
    this.status = s;
    this.btnPause.textContent = s.paused ? 'Weiter' : 'Pause';
    if (!this.visible) return;
    this.refresh(false);
  }

  private refresh(force: boolean): void {
    const s = this.status;
    if (!s) return;
    const st = s.st;
    const d = this.dev === 1;
    const pc = st[d ? ST.D_PC : ST.PC];
    const set = (k: string, v: number, n: number) => {
      const i = this.regIn[k];
      if (document.activeElement !== i) i.value = hex(v, n);
      i.readOnly = d || !s.paused;
    };
    set('pc', pc, 4); set('a', st[d ? ST.D_A : ST.A], 2); set('x', st[d ? ST.D_X : ST.X], 2);
    set('y', st[d ? ST.D_Y : ST.Y], 2); set('sp', st[d ? ST.D_SP : ST.SP], 2);
    const p = st[d ? ST.D_P : ST.P];
    FLAGS.forEach(([, bit], i) => this.flagEl[i].classList.toggle('on', ((p >> bit) & 1) === 1));
    const cyc = st[ST.CYC_HI] * 4294967296 + st[ST.CYC_LO];
    this.info.textContent = d
      ? `1541  LED ${st[ST.LED] ? 'an' : 'aus'}  Motor ${st[ST.MOTOR] ? 'an' : 'aus'}  Halbspur ${st[ST.HALFTRACK]}`
      : `Raster ${st[ST.RASTER]}  Zyklus ${st[ST.CYCLE]}  Port01 ${hex(st[ST.PORT1], 2)}  IRQ ${st[ST.IRQ] ? 1 : 0} NMI ${st[ST.NMI] ? 1 : 0} BA ${st[ST.BA] ? 1 : 0}  Takte ${cyc}`
        + (st[ST.JAMMED] ? '  CPU HAENGT' : '') + (s.stopped ? '  Haltepunkt' : '');

    const now = performance.now();
    const disDue = force || this.lastDev !== this.dev || (pc !== this.lastPc && (s.paused || now - this.lastDisAt > 250));
    if (disDue && !this.disBusy) {
      this.disBusy = true;
      this.lastPc = pc; this.lastDev = this.dev; this.lastDisAt = now;
      void this.emu.disasmAround(this.dev === 1 ? 2 : 0, pc, 12).then((lines) => {
        this.lines = lines;
        this.disBusy = false;
        this.paintDis();
      });
    }
    if (force || now - this.lastMemAt > 95) this.refreshMem(false);
  }

  private paintDis(): void {
    const pc = this.status ? this.status.st[this.dev === 1 ? ST.D_PC : ST.PC] : -1;
    const frag = document.createDocumentFragment();
    for (const l of this.lines) {
      const row = h('div', { class: 'dl' + (l.addr === pc ? ' pc' : '') + (this.bps.has(l.addr) && this.dev === 0 ? ' bp' : ''), role: 'option', 'aria-selected': l.addr === pc ? 'true' : 'false', tabindex: '0' },
        h('span', { class: 'dot', 'aria-hidden': 'true' }),
        h('span', { class: 'da' }, hex(l.addr, 4)),
        h('span', { class: 'db' }, l.bytes),
        h('span', { class: 'dt' }, l.text));
      row.addEventListener('click', () => this.toggleBp(l.addr));
      row.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); this.toggleBp(l.addr); } });
      frag.append(row);
    }
    this.disEl.replaceChildren(frag);
  }

  private refreshMem(force: boolean): void {
    if (!this.status || !this.visible || this.memBusy) return;
    if (this.editing && !force) return;
    if (this.followPc) {
      const pc = this.status.st[this.dev === 1 ? ST.D_PC : ST.PC];
      this.memAddr = pc & 0xfff0;
      if (document.activeElement !== this.addrIn) this.addrIn.value = hex(this.memAddr, 4);
    }
    this.memBusy = true;
    this.lastMemAt = performance.now();
    const space = parseInt(this.spaceSel.value, 10);
    const base = this.memAddr;
    void this.emu.readMem(space, base, ROWS * 16).then((d) => {
      this.memBusy = false;
      for (let r = 0; r < ROWS; r++) this.rowLabels[r].textContent = hex((base + r * 16) & 0xffff, 4);
      for (let i = 0; i < d.length; i++) {
        if (this.cells[i].firstElementChild) continue; // wird gerade bearbeitet
        if (d[i] !== this.cellVals[i] || force) {
          const changed = d[i] !== this.cellVals[i];
          this.cellVals[i] = d[i];
          this.cells[i].textContent = hex(d[i], 2);
          if (changed && !force) {
            this.cells[i].classList.add('chg');
            setTimeout(() => this.cells[i].classList.remove('chg'), 400);
          }
        }
      }
    });
  }
}
