// C64-Tastaturmatrix, Zuordnung PC-Tastatur -> C64, Joystick-Quellen.

export type Key = readonly [row: number, col: number];

/** Matrix nach Vertrag: row = PA-Bit (CIA1), col = PB-Bit. */
export const KEYS: Record<string, Key> = {
  DEL: [0, 0], RETURN: [0, 1], CRSR_R: [0, 2], F7: [0, 3], F1: [0, 4], F3: [0, 5], F5: [0, 6], CRSR_D: [0, 7],
  '3': [1, 0], W: [1, 1], A: [1, 2], '4': [1, 3], Z: [1, 4], S: [1, 5], E: [1, 6], LSHIFT: [1, 7],
  '5': [2, 0], R: [2, 1], D: [2, 2], '6': [2, 3], C: [2, 4], F: [2, 5], T: [2, 6], X: [2, 7],
  '7': [3, 0], Y: [3, 1], G: [3, 2], '8': [3, 3], B: [3, 4], H: [3, 5], U: [3, 6], V: [3, 7],
  '9': [4, 0], I: [4, 1], J: [4, 2], '0': [4, 3], M: [4, 4], K: [4, 5], O: [4, 6], N: [4, 7],
  '+': [5, 0], P: [5, 1], L: [5, 2], '-': [5, 3], '.': [5, 4], ':': [5, 5], '@': [5, 6], ',': [5, 7],
  '£': [6, 0], '*': [6, 1], ';': [6, 2], HOME: [6, 3], RSHIFT: [6, 4], '=': [6, 5], '^': [6, 6], '/': [6, 7],
  '1': [7, 0], '←': [7, 1], CTRL: [7, 2], '2': [7, 3], SPACE: [7, 4], 'C=': [7, 5], Q: [7, 6], STOP: [7, 7],
};

const L = KEYS.LSHIFT;

/** Der C64 fragt die Tastatur nur rund 60-mal pro Sekunde ab; kürzere Anschläge gingen verloren. */
const MIN_HOLD_MS = 50;

interface Entry { keys: Key[]; suppressShift: boolean; since: number; timer?: ReturnType<typeof setTimeout> }

/** Führt gedrückte Tasten mehrerer Quellen zusammen und meldet nur Änderungen. */
export class Matrix {
  private holds = new Map<string, Entry>();
  private sent = new Uint8Array(64);
  constructor(private send: (row: number, col: number, down: boolean) => void) {}

  hold(id: string, keys: Key[], suppressShift = false): void {
    clearTimeout(this.holds.get(id)?.timer);
    this.holds.set(id, { keys, suppressShift, since: performance.now() });
    this.flush();
  }
  release(id: string): void {
    const e = this.holds.get(id);
    if (!e || e.timer !== undefined) return;
    const left = MIN_HOLD_MS - (performance.now() - e.since);
    const drop = (): void => { if (this.holds.get(id) === e) { this.holds.delete(id); this.flush(); } };
    if (left > 0) e.timer = setTimeout(drop, left);
    else drop();
  }
  has(id: string): boolean { return this.holds.has(id); }
  releaseAll(): void {
    this.holds.clear();
    this.flush();
  }
  releasePrefix(prefix: string): void {
    for (const k of [...this.holds.keys()]) if (k.startsWith(prefix)) this.holds.delete(k);
    this.flush();
  }
  /** Alles erneut senden (nach Reset des Kerns nicht nötig, aber nach Laden eines Zustands sinnvoll). */
  private flush(): void {
    const want = new Uint8Array(64);
    let sup = false;
    for (const e of this.holds.values()) {
      if (e.suppressShift) sup = true;
      for (const [r, c] of e.keys) want[r * 8 + c] = 1;
    }
    if (sup) {
      want[KEYS.LSHIFT[0] * 8 + KEYS.LSHIFT[1]] = 0;
      want[KEYS.RSHIFT[0] * 8 + KEYS.RSHIFT[1]] = 0;
      // Tasten, die Shift ausdrücklich brauchen, setzen es selbst wieder (siehe unten)
      for (const e of this.holds.values()) if (e.keys.length > 1 && e.keys.includes(L) && !e.suppressShift) want[L[0] * 8 + L[1]] = 1;
    }
    for (let i = 0; i < 64; i++) {
      if (want[i] !== this.sent[i]) {
        this.sent[i] = want[i];
        this.send(i >> 3, i & 7, want[i] === 1);
      }
    }
  }
}

const k = (...names: string[]): Key[] => names.map((n) => KEYS[n]);

/** Positionelle Zuordnung nach KeyboardEvent.code. */
const POS: Record<string, { keys: Key[]; sup?: boolean }> = {};
for (const c of 'ABCDEFGHIJKLMNOPQRSTUVWXYZ') POS['Key' + c] = { keys: k(c) };
for (const d of '0123456789') POS['Digit' + d] = { keys: k(d) };
Object.assign(POS, {
  Minus: { keys: k('+') }, Equal: { keys: k('-') }, Backslash: { keys: k('=') }, IntlBackslash: { keys: k('=') },
  BracketLeft: { keys: k('@') }, BracketRight: { keys: k('*') }, Semicolon: { keys: k(':') }, Quote: { keys: k(';') },
  Comma: { keys: k(',') }, Period: { keys: k('.') }, Slash: { keys: k('/') }, Backquote: { keys: k('←') },
  Delete: { keys: k('£') }, End: { keys: k('^') },
  Backspace: { keys: k('DEL') }, Insert: { keys: k('DEL', 'LSHIFT') },
  Enter: { keys: k('RETURN') }, NumpadEnter: { keys: k('RETURN') }, Space: { keys: k('SPACE') },
  ShiftLeft: { keys: k('LSHIFT') }, ShiftRight: { keys: k('RSHIFT') }, ControlLeft: { keys: k('CTRL') }, ControlRight: { keys: k('CTRL') },
  Home: { keys: k('HOME') }, Escape: { keys: k('STOP') }, PageDown: { keys: k('STOP') }, Tab: { keys: k('C=') }, AltLeft: { keys: k('C=') },
  ArrowDown: { keys: k('CRSR_D'), sup: true }, ArrowRight: { keys: k('CRSR_R'), sup: true },
  ArrowUp: { keys: k('CRSR_D', 'LSHIFT') }, ArrowLeft: { keys: k('CRSR_R', 'LSHIFT') },
  F1: { keys: k('F1'), sup: true }, F3: { keys: k('F3'), sup: true }, F5: { keys: k('F5'), sup: true }, F7: { keys: k('F7'), sup: true },
  F2: { keys: k('F1', 'LSHIFT') }, F4: { keys: k('F3', 'LSHIFT') }, F6: { keys: k('F5', 'LSHIFT') }, F8: { keys: k('F7', 'LSHIFT') },
});

/** Symbolische Zuordnung nach erzeugtem Zeichen (deutsche Tastatur): Zeichen -> [C64-Taste, Shift: ja/nein/egal]. */
const SYM: Record<string, [string, boolean | undefined]> = {};
for (const c of 'abcdefghijklmnopqrstuvwxyz') { SYM[c] = [c.toUpperCase(), undefined]; SYM[c.toUpperCase()] = [c.toUpperCase(), undefined]; }
for (const d of '0123456789') SYM[d] = [d, false];
const shifted: Record<string, string> = { '!': '1', '"': '2', '#': '3', $: '4', '%': '5', '&': '6', "'": '7', '(': '8', ')': '9', '<': ',', '>': '.', '?': '/', '[': ':', ']': ';' };
for (const [ch, key] of Object.entries(shifted)) SYM[ch] = [key, true];
for (const ch of '+-*/,.:;=@^£') SYM[ch] = [ch, false];
Object.assign(SYM, {
  ' ': ['SPACE', false], _: ['←', false], '\\': ['£', false], '§': ['£', false], '°': ['^', false], '´': ['=', false], '`': ['←', false],
  '~': ['^', false], 'ä': [';', false], 'ö': [':', false], 'ü': ['@', false], 'ß': ['-', false],
  'Ä': [';', true], 'Ö': [':', true], 'Ü': ['@', true],
});

export type KbJoyMode = 'off' | 'cursor' | 'numpad';

export interface KeyboardOptions {
  keymap: () => 'symbolic' | 'positional';
  kbJoy: () => KbJoyMode;
  /** Gibt true zurück, wenn die Taste als Hotkey verbraucht wurde. */
  hotkey: (e: KeyboardEvent) => boolean;
  /** Soll die Tastatur aktuell für den C64 abgefangen werden? */
  capture: () => boolean;
}

export const JOY = { UP: 1, DOWN: 2, LEFT: 4, RIGHT: 8, FIRE: 16 } as const;

export class KeyboardInput {
  private joyKeys = new Map<string, number>();
  constructor(
    private matrix: Matrix,
    private restore: (down: boolean) => void,
    private joy: (bits: number) => void,
    private o: KeyboardOptions,
  ) {}

  attach(): void {
    window.addEventListener('keydown', (e) => this.down(e));
    window.addEventListener('keyup', (e) => this.up(e));
    window.addEventListener('blur', () => this.releaseAll());
    document.addEventListener('visibilitychange', () => { if (document.hidden) this.releaseAll(); });
  }

  capturing(): boolean { return this.o.capture(); }

  releaseAll(): void {
    this.matrix.releasePrefix('kb:');
    this.restore(false);
    if (this.joyKeys.size) { this.joyKeys.clear(); this.joy(0); }
  }

  private joyBitFor(code: string): number {
    const m = this.o.kbJoy();
    if (m === 'cursor') {
      switch (code) {
        case 'ArrowUp': return JOY.UP;
        case 'ArrowDown': return JOY.DOWN;
        case 'ArrowLeft': return JOY.LEFT;
        case 'ArrowRight': return JOY.RIGHT;
        case 'ControlLeft': case 'ControlRight': return JOY.FIRE;
      }
    } else if (m === 'numpad') {
      switch (code) {
        case 'Numpad8': return JOY.UP;
        case 'Numpad2': case 'Numpad5': return JOY.DOWN;
        case 'Numpad4': return JOY.LEFT;
        case 'Numpad6': return JOY.RIGHT;
        case 'Numpad7': return JOY.UP | JOY.LEFT;
        case 'Numpad9': return JOY.UP | JOY.RIGHT;
        case 'Numpad1': return JOY.DOWN | JOY.LEFT;
        case 'Numpad3': return JOY.DOWN | JOY.RIGHT;
        case 'Numpad0': case 'NumpadEnter': case 'NumpadAdd': return JOY.FIRE;
      }
    }
    return 0;
  }

  private joyBits(): number {
    let b = 0;
    for (const v of this.joyKeys.values()) b |= v;
    return b;
  }

  private down(e: KeyboardEvent): void {
    if (!this.o.capture() || e.metaKey) return;
    if (this.o.hotkey(e)) { e.preventDefault(); return; }
    const jb = this.joyBitFor(e.code);
    if (jb) {
      e.preventDefault();
      this.joyKeys.set(e.code, jb);
      this.joy(this.joyBits());
      return;
    }
    if (e.code === 'PageUp') { e.preventDefault(); this.restore(true); return; }
    const altGr = e.getModifierState('AltGraph') || e.code === 'AltRight';
    if (e.code === 'AltRight') { this.matrix.release('kb:ControlLeft'); return; }
    if (e.ctrlKey && !altGr && e.key.length === 1 && /[a-z]/i.test(e.key)) return; // Browser-Kürzel nicht stören
    const id = 'kb:' + e.code;
    if (e.repeat) { if (this.matrix.has(id) || this.isMapped(e)) e.preventDefault(); return; }

    if (this.o.keymap() === 'symbolic' && e.key.length === 1 && !(e.ctrlKey && !altGr && e.code !== 'ControlLeft')) {
      const s = SYM[e.key];
      if (s) {
        e.preventDefault();
        const key = KEYS[s[0]];
        if (s[1] === true) this.matrix.hold(id, [key, L]);
        else if (s[1] === false) this.matrix.hold(id, [key], true);
        else this.matrix.hold(id, [key]);
        return;
      }
    }
    const p = POS[e.code];
    if (p) {
      e.preventDefault();
      this.matrix.hold(id, p.keys, p.sup === true);
    }
  }

  private isMapped(e: KeyboardEvent): boolean {
    return POS[e.code] !== undefined || (e.key.length === 1 && SYM[e.key] !== undefined);
  }

  private up(e: KeyboardEvent): void {
    if (e.code === 'PageUp') { this.restore(false); }
    if (this.joyKeys.delete(e.code)) { this.joy(this.joyBits()); }
    const id = 'kb:' + e.code;
    if (this.matrix.has(id)) { e.preventDefault(); this.matrix.release(id); }
  }
}

/** Fasst Joystick-Quellen (Tastatur, Gamepad, Touch) zusammen und sendet an den gewählten Port. */
export class JoyHub {
  private src: Record<string, number> = {};
  private sent = [0, 0, 0];
  port: 1 | 2 = 2;
  constructor(private send: (port: number, bits: number) => void) {}
  set(source: string, bits: number): void {
    if (this.src[source] === bits) return;
    this.src[source] = bits;
    this.flush();
  }
  setPort(p: 1 | 2): void {
    this.port = p;
    this.flush();
  }
  private flush(): void {
    let b = 0;
    for (const v of Object.values(this.src)) b |= v;
    for (const p of [1, 2]) {
      const want = p === this.port ? b : 0;
      if (this.sent[p] !== want) {
        this.sent[p] = want;
        this.send(p, want);
      }
    }
  }
}

/** Liest das erste angeschlossene Gamepad. */
export function readGamepad(): number | null {
  if (!navigator.getGamepads) return null;
  const pads = navigator.getGamepads();
  for (const p of pads) {
    if (!p || !p.connected) continue;
    let b = 0;
    const ax = p.axes[0] ?? 0;
    const ay = p.axes[1] ?? 0;
    if (ay < -0.5) b |= JOY.UP;
    if (ay > 0.5) b |= JOY.DOWN;
    if (ax < -0.5) b |= JOY.LEFT;
    if (ax > 0.5) b |= JOY.RIGHT;
    const btn = (i: number) => !!p.buttons[i]?.pressed;
    if (btn(12)) b |= JOY.UP;
    if (btn(13)) b |= JOY.DOWN;
    if (btn(14)) b |= JOY.LEFT;
    if (btn(15)) b |= JOY.RIGHT;
    if (btn(0) || btn(1) || btn(2) || btn(3) || btn(5) || btn(7)) b |= JOY.FIRE;
    return b;
  }
  return null;
}
