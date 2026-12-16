// Bildschirmtastatur (C64-Layout, Shift/C=/Ctrl klebend) und virtueller Joystick. Pointer Events, Multi-Touch.

import { JOY, KEYS, type Key, type Matrix } from './keyboard';
import { h } from './ui';

interface KDef { label: string; keys?: string[]; w?: number; mod?: 'SHIFT' | 'C=' | 'CTRL'; restore?: boolean; cls?: string; aria?: string }

const k = (label: string, keys?: string[], w = 1, extra: Partial<KDef> = {}): KDef => ({ label, keys: keys ?? [label], w, ...extra });

const ROWS_DEF: KDef[][] = [
  [k('←', ['←']), ...'1234567890'.split('').map((c) => k(c)), k('+'), k('-'), k('£', ['£']), k('Home', ['HOME'], 1.4), k('Del', ['DEL'], 1.4)],
  [{ label: 'Ctrl', mod: 'CTRL', w: 1.4 }, ...'QWERTYUIOP'.split('').map((c) => k(c)), k('@'), k('*'), k('↑', ['^']), { label: 'Rest.', restore: true, w: 1.4, aria: 'Restore' }],
  [k('Stop', ['STOP'], 1.4, { aria: 'Run/Stop' }), ...'ASDFGHJKL'.split('').map((c) => k(c)), k(':'), k(';'), k('='), k('Return', ['RETURN'], 1.8)],
  [{ label: 'C=', mod: 'C=', w: 1.2 }, { label: 'Shift', mod: 'SHIFT', w: 1.5 }, ...'ZXCVBNM'.split('').map((c) => k(c)), k(','), k('.'), k('/'), { label: 'Shift', mod: 'SHIFT', w: 1.2 }, k('↕', ['CRSR_D'], 1, { aria: 'Cursor runter (mit Shift hoch)' }), k('↔', ['CRSR_R'], 1, { aria: 'Cursor rechts (mit Shift links)' })],
  [k('F1', ['F1'], 1.2), k('F3', ['F3'], 1.2), k('F5', ['F5'], 1.2), k('F7', ['F7'], 1.2), k('Leertaste', ['SPACE'], 8, { cls: 'space' })],
];

export class TouchControls {
  readonly el: HTMLElement;
  private kb: HTMLElement;
  private latched = new Set<string>();
  private pointerKeys = new Map<number, { id: string; mod?: string; restore?: boolean }>();
  private padBits = 0;
  private fireBits = 0;

  constructor(private matrix: Matrix, private restore: (down: boolean) => void, private joy: (bits: number) => void) {
    this.kb = h('div', { class: 'tk', role: 'group', 'aria-label': 'C64-Tastatur' });
    this.buildKeyboard();
    this.el = h('div', { class: 'touch', hidden: true }, this.buildPad(), this.kb, this.buildFire());
  }

  setVisible(v: boolean): void {
    this.el.hidden = !v;
    if (!v) this.releaseAll();
  }
  setKeyboardVisible(v: boolean): void { this.kb.hidden = !v; this.el.classList.toggle('nokb', !v); }
  get keyboardVisible(): boolean { return !this.kb.hidden; }

  releaseAll(): void {
    this.matrix.releasePrefix('touch:');
    this.latched.clear();
    this.pointerKeys.clear();
    this.kb.querySelectorAll('.latched,.down').forEach((e) => e.classList.remove('latched', 'down'));
    this.padBits = 0; this.fireBits = 0;
    this.joy(0);
  }

  private buildKeyboard(): void {
    for (const row of ROWS_DEF) {
      const r = h('div', { class: 'tkr' });
      for (const d of row) {
        const b = h('button', { type: 'button', class: 'tkey' + (d.cls ? ' ' + d.cls : '') + (d.mod ? ' mod' : ''), style: `flex:${d.w ?? 1} 1 0`, 'aria-label': d.aria ?? d.label, 'aria-pressed': d.mod ? 'false' : null, tabindex: '-1' }, d.label);
        b.addEventListener('pointerdown', (e) => { e.preventDefault(); b.setPointerCapture(e.pointerId); this.keyDown(d, b, e.pointerId); });
        const up = (e: PointerEvent) => { this.keyUp(d, b, e.pointerId); };
        b.addEventListener('pointerup', up);
        b.addEventListener('pointercancel', up);
        b.addEventListener('contextmenu', (e) => e.preventDefault());
        b.addEventListener('keydown', (e) => { // Tastaturbedienung der Schaltfläche selbst
          if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); e.stopPropagation(); if (!e.repeat) { this.keyDown(d, b, -1); setTimeout(() => this.keyUp(d, b, -1), 80); } }
        });
        r.append(b);
      }
      this.kb.append(r);
    }
  }

  private modKey(m: string): Key { return m === 'SHIFT' ? KEYS.LSHIFT : m === 'C=' ? KEYS['C='] : KEYS.CTRL; }

  private keyDown(d: KDef, b: HTMLElement, pid: number): void {
    if (d.mod) {
      const m = d.mod;
      const on = !this.latched.has(m);
      if (on) { this.latched.add(m); this.matrix.hold('touch:mod:' + m, [this.modKey(m)]); }
      else { this.latched.delete(m); this.matrix.release('touch:mod:' + m); }
      this.kb.querySelectorAll('.tkey.mod').forEach((e) => {
        if (e.textContent === d.label) { e.classList.toggle('latched', on); e.setAttribute('aria-pressed', String(on)); }
      });
      return;
    }
    b.classList.add('down');
    if (d.restore) { this.pointerKeys.set(pid, { id: '', restore: true }); this.restore(true); return; }
    const id = 'touch:' + pid + ':' + d.label;
    this.pointerKeys.set(pid, { id });
    this.matrix.hold(id, d.keys!.map((n) => KEYS[n]));
  }

  private keyUp(d: KDef, b: HTMLElement, pid: number): void {
    if (d.mod) return;
    const p = this.pointerKeys.get(pid);
    b.classList.remove('down');
    if (!p) return;
    this.pointerKeys.delete(pid);
    if (p.restore) this.restore(false);
    else this.matrix.release(p.id);
    // klebende Modifikatoren nach der nächsten normalen Taste lösen
    if (this.latched.size) {
      for (const m of this.latched) this.matrix.release('touch:mod:' + m);
      this.latched.clear();
      this.kb.querySelectorAll('.latched').forEach((e) => { e.classList.remove('latched'); e.setAttribute('aria-pressed', 'false'); });
    }
  }

  private buildPad(): HTMLElement {
    const knob = h('div', { class: 'knob' });
    const pad = h('div', { class: 'tpad', role: 'application', 'aria-label': 'Joystick' }, knob);
    let active = -1;
    const update = (e: PointerEvent) => {
      const r = pad.getBoundingClientRect();
      const rad = r.width / 2;
      let dx = (e.clientX - (r.left + rad)) / rad;
      let dy = (e.clientY - (r.top + rad)) / rad;
      const len = Math.hypot(dx, dy);
      if (len > 1) { dx /= len; dy /= len; }
      knob.style.transform = `translate(${(dx * 35).toFixed(1)}%, ${(dy * 35).toFixed(1)}%)`;
      let b = 0;
      if (len > 0.3) {
        if (dx > 0.38) b |= JOY.RIGHT;
        if (dx < -0.38) b |= JOY.LEFT;
        if (dy > 0.38) b |= JOY.DOWN;
        if (dy < -0.38) b |= JOY.UP;
      }
      this.padBits = b;
      this.joy(this.padBits | this.fireBits);
    };
    pad.addEventListener('pointerdown', (e) => { e.preventDefault(); if (active >= 0) return; active = e.pointerId; pad.setPointerCapture(e.pointerId); update(e); });
    pad.addEventListener('pointermove', (e) => { if (e.pointerId === active) update(e); });
    const end = (e: PointerEvent) => {
      if (e.pointerId !== active) return;
      active = -1;
      knob.style.transform = '';
      this.padBits = 0;
      this.joy(this.padBits | this.fireBits);
    };
    pad.addEventListener('pointerup', end);
    pad.addEventListener('pointercancel', end);
    pad.addEventListener('contextmenu', (e) => e.preventDefault());
    return pad;
  }

  private buildFire(): HTMLElement {
    const f = h('button', { type: 'button', class: 'tfire', 'aria-label': 'Feuer', tabindex: '-1' }, 'Feuer');
    const set = (on: boolean) => { this.fireBits = on ? JOY.FIRE : 0; f.classList.toggle('down', on); this.joy(this.padBits | this.fireBits); };
    f.addEventListener('pointerdown', (e) => { e.preventDefault(); f.setPointerCapture(e.pointerId); set(true); });
    f.addEventListener('pointerup', () => set(false));
    f.addEventListener('pointercancel', () => set(false));
    f.addEventListener('contextmenu', (e) => e.preventDefault());
    return f;
  }
}
