// Test-Kern für ?mock=1: zeichnet ein Testbild und erzeugt einen Ton. Keine echte Emulation.

import { FB_H, FB_W, MediaKind, type CoreApi } from './core';
import type { DirInfo } from './protocol';

const CYCLES_PER_FRAME = 63 * 312;
const CLOCK = 985248;
const hex = (v: number, n: number) => v.toString(16).toUpperCase().padStart(n, '0');

const OPS: Record<number, { m: string; len: number; cyc: number }> = {
  0xa2: { m: 'LDX #$', len: 2, cyc: 2 },
  0x8e: { m: 'STX $', len: 3, cyc: 4 },
  0xe8: { m: 'INX', len: 1, cyc: 2 },
  0x4c: { m: 'JMP $', len: 3, cyc: 3 },
  0xea: { m: 'NOP', len: 1, cyc: 2 },
};

export class MockCore implements CoreApi {
  readonly isMock = true;
  private fb = new Uint8Array(FB_W * FB_H);
  private ram = new Uint8Array(65536);
  private regs = { pc: 0xc000, a: 0, x: 0, y: 0, sp: 0xfd, p: 0x24 };
  private cycles = 0;
  private frameCyc = 0;
  private frames = 0;
  private sr = 48000;
  private phase = 0;
  private acc = 0;
  private samples = new Float32Array(2048);
  private nSamples = 0;
  private keys = new Uint8Array(64);
  private joy = [0, 0, 0];
  private restoreDown = false;
  private bps = new Set<number>();
  private disk: Uint8Array | null = null;
  private diskIsG64 = false;
  private dirty = false;
  private driveRom = false;
  private driveOn = true;
  private cart = false;
  private bx = 40;
  private by = 30;
  private bdx = 2;
  private bdy = 1;

  constructor() {
    this.ram.set([0xa2, 0x00, 0x8e, 0x20, 0xd0, 0xe8, 0x4c, 0x02, 0xc0], 0xc000);
  }

  init(sr: number): void { this.sr = sr; }
  setRom(kind: number, data: Uint8Array): boolean {
    const sizes = [8192, 8192, 4096, 16384];
    if (data.length !== sizes[kind]) return false;
    if (kind === 3) this.driveRom = true;
    return true;
  }
  reset(): void {
    this.regs = { pc: 0xc000, a: 0, x: 0, y: 0, sp: 0xfd, p: 0x24 };
    this.cycles = 0; this.frameCyc = 0;
  }
  private exec(): number {
    const r = this.regs;
    const op = this.ram[r.pc];
    const info = OPS[op];
    if (!info) { r.pc = (r.pc + 1) & 0xffff; return 2; }
    const arg = this.ram[(r.pc + 1) & 0xffff] | (this.ram[(r.pc + 2) & 0xffff] << 8);
    switch (op) {
      case 0xa2: r.x = arg & 0xff; r.pc += 2; break;
      case 0x8e: this.ram[arg] = r.x; r.pc += 3; break;
      case 0xe8: r.x = (r.x + 1) & 0xff; r.pc += 1; break;
      case 0x4c: r.pc = arg; break;
      default: r.pc += 1;
    }
    r.pc &= 0xffff;
    return info.cyc;
  }
  runFrame(): number {
    let first = true;
    while (this.frameCyc < CYCLES_PER_FRAME) {
      if (!first && this.bps.has(this.regs.pc)) return 0;
      first = false;
      const c = this.exec();
      this.frameCyc += c; this.cycles += c;
    }
    this.frameCyc -= CYCLES_PER_FRAME;
    this.endFrame();
    return 1;
  }
  runCycles(n: number): number {
    let done = 0;
    while (done < n) {
      if (done > 0 && this.bps.has(this.regs.pc)) break;
      const c = this.exec();
      done += c; this.cycles += c; this.frameCyc += c;
      if (this.frameCyc >= CYCLES_PER_FRAME) { this.frameCyc -= CYCLES_PER_FRAME; this.endFrame(); }
    }
    return done;
  }
  step(): void { this.runCycles(1); }

  private endFrame(): void {
    this.frames++;
    this.draw();
    // Ton: 440 Hz, höher bei Tastendruck
    let any = false;
    for (let i = 0; i < 64; i++) if (this.keys[i]) { any = true; this.dirty = this.disk !== null || this.dirty; break; }
    const fire = (this.joy[1] | this.joy[2]) & 16;
    const freq = fire ? 660 : any ? 880 : 440;
    this.acc += this.sr * (CYCLES_PER_FRAME / CLOCK);
    const n = Math.floor(this.acc);
    this.acc -= n;
    if (this.nSamples + n > this.samples.length) this.samples = new Float32Array((this.nSamples + n) * 2);
    for (let i = 0; i < n; i++) {
      this.samples[this.nSamples++] = Math.sin(this.phase) * 0.12;
      this.phase += (2 * Math.PI * freq) / this.sr;
    }
    if (this.phase > 1e6) this.phase %= 2 * Math.PI;
  }

  private rect(x: number, y: number, w: number, h: number, c: number): void {
    for (let j = Math.max(0, y); j < Math.min(FB_H, y + h); j++) {
      const o = j * FB_W;
      for (let i = Math.max(0, x); i < Math.min(FB_W, x + w); i++) this.fb[o + i] = c;
    }
  }

  private draw(): void {
    this.fb.fill(14);
    this.rect(124, 51, 320, 200, 6);
    // Rahmen der sichtbaren Ausschnitts: Spalte 92, Zeile 15, 384x272
    this.rect(92, 15, 384, 1, 1); this.rect(92, 286, 384, 1, 1);
    this.rect(92, 15, 1, 272, 1); this.rect(475, 15, 1, 272, 1);
    // Gitter in den Ecken des Anzeigefensters
    for (let x = 124; x < 444; x += 8) this.rect(x, 51, 1, 200, x % 40 === 4 ? 12 : 11);
    for (let y = 51; y < 251; y += 8) this.rect(124, y, 320, 1, y % 40 === 3 ? 12 : 11);
    // Farbbalken
    for (let i = 0; i < 16; i++) this.rect(124 + i * 20, 60, 20, 24, i);
    // Tastenmatrix
    for (let r = 0; r < 8; r++) for (let c = 0; c < 8; c++) {
      this.rect(134 + c * 11, 100 + r * 11, 10, 10, this.keys[r * 8 + c] ? 1 : 0);
    }
    if (this.restoreDown) this.rect(134, 190, 10, 4, 2);
    // Joystick Port 1 und 2
    for (let p = 1; p <= 2; p++) {
      const b = this.joy[p];
      const ox = 240 + (p - 1) * 70, oy = 130;
      this.rect(ox + 12, oy, 10, 10, b & 1 ? 1 : 11);
      this.rect(ox + 12, oy + 24, 10, 10, b & 2 ? 1 : 11);
      this.rect(ox, oy + 12, 10, 10, b & 4 ? 1 : 11);
      this.rect(ox + 24, oy + 12, 10, 10, b & 8 ? 1 : 11);
      this.rect(ox + 12, oy + 12, 10, 10, b & 16 ? 2 : 0);
    }
    // springendes Quadrat
    this.bx += this.bdx; this.by += this.bdy;
    if (this.bx < 124 || this.bx > 428) this.bdx = -this.bdx;
    if (this.by < 190 || this.by > 234) this.bdy = -this.bdy;
    this.bx = Math.min(Math.max(this.bx, 124), 428); this.by = Math.min(Math.max(this.by, 190), 234);
    this.rect(this.bx, this.by, 16, 16, 7);
    this.rect(this.bx + 4, this.by + 4, 8, 8, 10);
    // Bildzähler als Balken
    this.rect(124, 245, (this.frames % 320), 4, 5);
  }

  frame(): Uint8Array { return this.fb; }
  audio(): Float32Array { return this.samples.subarray(0, this.nSamples); }
  audioClear(): void { this.nSamples = 0; }
  setSampleRate(hz: number): void { this.sr = hz; }
  setSidModel(_m: number): void { /* ohne Wirkung */ }
  key(row: number, col: number, down: boolean): void { this.keys[(row & 7) * 8 + (col & 7)] = down ? 1 : 0; }
  restore(down: boolean): void { this.restoreDown = down; }
  joystick(port: number, bits: number): void { if (port === 1 || port === 2) this.joy[port] = bits; }

  mediaDetect(name: string, _data: Uint8Array): number {
    const n = name.toLowerCase();
    if (n.endsWith('.prg')) return MediaKind.Prg;
    if (n.endsWith('.p00')) return MediaKind.P00;
    if (n.endsWith('.t64')) return MediaKind.T64;
    if (n.endsWith('.d64')) return MediaKind.D64;
    if (n.endsWith('.g64')) return MediaKind.G64;
    if (n.endsWith('.crt')) return MediaKind.Crt;
    return MediaKind.Unknown;
  }
  mediaDir(kind: number, _data: Uint8Array): DirInfo | null {
    if (kind !== MediaKind.D64 && kind !== MediaKind.T64) return null;
    return {
      name: 'MOCK DISK',
      entries: ['HELLO', 'DEMO 1', 'MUSIK', 'SPIEL MIT LANGEM NAMEN'].map((name, index) => ({
        index, name, type: index === 2 ? 'SEQ' : 'PRG', blocks: 3 + index * 17,
      })),
    };
  }
  mediaRun(kind: number, _data: Uint8Array, _index: number): boolean {
    this.reset();
    return kind >= MediaKind.Prg && kind <= MediaKind.D64;
  }
  diskInsert(data: Uint8Array): boolean {
    if (!this.driveRom) return false;
    this.disk = data.slice(); this.dirty = false;
    this.diskIsG64 = data.length > 100000 && data[0] === 0x47;
    return true;
  }
  diskEject(): void { this.disk = null; this.dirty = false; }
  diskDirty(): boolean { return this.dirty; }
  diskWriteProtect(_on: boolean): void { /* ohne Wirkung */ }
  diskExport(g64: boolean): Uint8Array | null {
    if (!this.disk) return null;
    return g64 === this.diskIsG64 ? this.disk.slice() : null;
  }
  cartInsert(_data: Uint8Array): boolean { this.cart = true; this.reset(); return true; }
  cartEject(): void { this.cart = false; this.reset(); }
  driveEnable(on: boolean): void { this.driveOn = on; }
  snapshotSave(): Uint8Array | null {
    const s = JSON.stringify({ regs: this.regs, frames: this.frames, cycles: this.cycles, ram: Array.from(this.ram.subarray(0xc000, 0xc010)) });
    return new TextEncoder().encode('MOCKSNAP' + s);
  }
  snapshotLoad(data: Uint8Array): boolean {
    const t = new TextDecoder().decode(data);
    if (!t.startsWith('MOCKSNAP')) return false;
    try {
      const o = JSON.parse(t.slice(8));
      this.regs = o.regs; this.frames = o.frames; this.cycles = o.cycles;
      return true;
    } catch { return false; }
  }
  status(): Uint32Array {
    const s = new Uint32Array(32);
    const r = this.regs;
    s[0] = r.pc; s[1] = r.a; s[2] = r.x; s[3] = r.y; s[4] = r.sp; s[5] = r.p;
    s[6] = Math.floor(this.frameCyc / 63) % 312; s[7] = (this.frameCyc % 63) + 1; s[8] = 0x37;
    s[11] = 1; s[12] = this.cycles >>> 0; s[13] = Math.floor(this.cycles / 4294967296); s[14] = 1;
    s[16] = 0xeaa0; s[17] = 0; s[18] = 0; s[19] = 0; s[20] = 0xff; s[21] = 0x24;
    s[22] = this.disk && (this.frames >> 4) % 2 ? 1 : 0; s[23] = this.disk ? 1 : 0; s[24] = 36;
    s[25] = this.disk ? 1 : 0; s[26] = this.driveRom ? 1 : 0; s[27] = this.driveOn ? 1 : 0; s[28] = this.cart ? 1 : 0;
    return s;
  }
  peek(space: number, addr: number): number {
    addr &= 0xffff;
    return space === 2 ? (addr * 7 + 3) & 0xff : this.ram[addr];
  }
  poke(space: number, addr: number, val: number): void {
    if (space !== 2) this.ram[addr & 0xffff] = val & 0xff;
  }
  disasm(space: number, addr: number, lines: number): { text: string; next: number } {
    let out = '';
    let a = addr & 0xffff;
    for (let i = 0; i < lines; i++) {
      const op = this.peek(space, a);
      const info = OPS[op];
      const len = info ? info.len : 1;
      const b: string[] = [];
      for (let k = 0; k < len; k++) b.push(hex(this.peek(space, a + k), 2));
      let t = '.BYTE $' + hex(op, 2);
      if (info) {
        const lo = this.peek(space, a + 1), hi = this.peek(space, a + 2);
        t = info.m + (len === 2 ? hex(lo, 2) : len === 3 ? hex(lo | (hi << 8), 4) : '');
      }
      out += hex(a, 4) + '\t' + b.join(' ') + '\t' + t + '\n';
      a = (a + len) & 0xffff;
    }
    return { text: out, next: a };
  }
  setReg(which: number, val: number): void {
    const r = this.regs;
    if (which === 0) r.pc = val & 0xffff; else if (which === 1) r.a = val & 255; else if (which === 2) r.x = val & 255;
    else if (which === 3) r.y = val & 255; else if (which === 4) r.sp = val & 255; else if (which === 5) r.p = val & 255;
  }
  bpAdd(addr: number): void { this.bps.add(addr & 0xffff); }
  bpRemove(addr: number): void { this.bps.delete(addr & 0xffff); }
  bpClear(): void { this.bps.clear(); }
}
