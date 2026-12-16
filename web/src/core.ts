// Typisierter Wrapper um die rohe C-ABI des WASM-Kerns (siehe docs/ARCHITECTURE.md, "c64-wasm").

import type { DirInfo } from './protocol';

export const FB_W = 504;
export const FB_H = 312;

export const RomKind = { Basic: 0, Kernal: 1, Chargen: 2, Drive: 3 } as const;
export const MediaKind = { Unknown: 0, Prg: 1, P00: 2, T64: 3, D64: 4, G64: 5, Crt: 6 } as const;

/** Indizes im Status-Array (32 x u32). */
export const ST = {
  PC: 0, A: 1, X: 2, Y: 3, SP: 4, P: 5, RASTER: 6, CYCLE: 7, PORT1: 8, IRQ: 9, NMI: 10, BA: 11,
  CYC_LO: 12, CYC_HI: 13, AT_INSN: 14, JAMMED: 15,
  D_PC: 16, D_A: 17, D_X: 18, D_Y: 19, D_SP: 20, D_P: 21,
  LED: 22, MOTOR: 23, HALFTRACK: 24, DISK: 25, DRIVE_ROM: 26, DRIVE_ON: 27, CART: 28,
} as const;

export interface CoreApi {
  readonly isMock: boolean;
  init(sampleRate: number): void;
  setRom(kind: number, data: Uint8Array): boolean;
  reset(): void;
  /** 1 = Bild fertig, 0 = Haltepunkt */
  runFrame(): number;
  runCycles(n: number): number;
  step(): void;
  /** Sicht auf den Framebuffer (nur bis zum nächsten Aufruf in den Kern gültig). */
  frame(): Uint8Array;
  audio(): Float32Array;
  audioClear(): void;
  setSampleRate(hz: number): void;
  setSidModel(m: number): void;
  key(row: number, col: number, down: boolean): void;
  restore(down: boolean): void;
  joystick(port: number, bits: number): void;
  mediaDetect(name: string, data: Uint8Array): number;
  mediaDir(kind: number, data: Uint8Array): DirInfo | null;
  mediaRun(kind: number, data: Uint8Array, index: number): boolean;
  diskInsert(data: Uint8Array): boolean;
  diskEject(): void;
  diskDirty(): boolean;
  diskWriteProtect(on: boolean): void;
  diskExport(g64: boolean): Uint8Array | null;
  cartInsert(data: Uint8Array): boolean;
  cartEject(): void;
  driveEnable(on: boolean): void;
  snapshotSave(): Uint8Array | null;
  snapshotLoad(data: Uint8Array): boolean;
  status(): Uint32Array;
  peek(space: number, addr: number): number;
  poke(space: number, addr: number, val: number): void;
  disasm(space: number, addr: number, lines: number): { text: string; next: number };
  setReg(which: number, val: number): void;
  bpAdd(addr: number): void;
  bpRemove(addr: number): void;
  bpClear(): void;
}

type Fn = (...a: number[]) => number;
type Exports = Record<string, Fn> & { memory: WebAssembly.Memory };

const enc = new TextEncoder();
const dec = new TextDecoder();

export class WasmCore implements CoreApi {
  readonly isMock = false;
  private ex: Exports;

  constructor(ex: Exports) {
    this.ex = ex;
  }

  private f(name: string): Fn {
    const fn = this.ex[name];
    if (typeof fn !== 'function') throw new Error('WASM-Export fehlt: ' + name);
    return fn;
  }
  private c(name: string, ...a: number[]): number {
    return this.f(name)(...a);
  }
  private mem(): ArrayBuffer {
    return this.ex.memory.buffer;
  }
  /** Daten in den WASM-Speicher kopieren, f aufrufen, wieder freigeben. */
  private withData<T>(data: Uint8Array, fn: (ptr: number, len: number) => T): T {
    const len = data.length;
    const ptr = this.c('alloc', Math.max(len, 1)) >>> 0;
    try {
      new Uint8Array(this.mem(), ptr, len).set(data);
      return fn(ptr, len);
    } finally {
      this.c('dealloc', ptr, Math.max(len, 1));
    }
  }
  private text(): string {
    const p = this.c('c64_text_ptr') >>> 0;
    const l = this.c('c64_text_len') >>> 0;
    return dec.decode(new Uint8Array(this.mem(), p, l));
  }
  private dataBuf(): Uint8Array {
    const p = this.c('c64_data_ptr') >>> 0;
    const l = this.c('c64_data_len') >>> 0;
    return new Uint8Array(this.mem(), p, l).slice();
  }

  init(sr: number): void { this.c('c64_init', sr); }
  setRom(kind: number, data: Uint8Array): boolean {
    return this.withData(data, (p, l) => this.c('c64_set_rom', kind, p, l)) === 1;
  }
  reset(): void { this.c('c64_reset'); }
  runFrame(): number { return this.c('c64_run_frame'); }
  runCycles(n: number): number { return this.c('c64_run_cycles', n) >>> 0; }
  step(): void { this.c('c64_step'); }
  frame(): Uint8Array {
    return new Uint8Array(this.mem(), this.c('c64_frame_ptr') >>> 0, FB_W * FB_H);
  }
  audio(): Float32Array {
    const len = this.c('c64_audio_len') >>> 0;
    if (len === 0) return new Float32Array(0);
    return new Float32Array(this.mem(), this.c('c64_audio_ptr') >>> 0, len);
  }
  audioClear(): void { this.c('c64_audio_clear'); }
  setSampleRate(hz: number): void { this.c('c64_set_sample_rate', hz); }
  setSidModel(m: number): void { this.c('c64_set_sid_model', m); }
  key(row: number, col: number, down: boolean): void { this.c('c64_key', row, col, down ? 1 : 0); }
  restore(down: boolean): void { this.c('c64_restore', down ? 1 : 0); }
  joystick(port: number, bits: number): void { this.c('c64_joystick', port, bits); }
  mediaDetect(name: string, data: Uint8Array): number {
    const nb = enc.encode(name);
    return this.withData(nb, (np, nl) => this.withData(data, (p, l) => this.c('c64_media_detect', np, nl, p, l)));
  }
  mediaDir(kind: number, data: Uint8Array): DirInfo | null {
    const ok = this.withData(data, (p, l) => this.c('c64_media_dir', kind, p, l));
    if (ok !== 1) return null;
    try {
      return JSON.parse(this.text()) as DirInfo;
    } catch {
      return null;
    }
  }
  mediaRun(kind: number, data: Uint8Array, index: number): boolean {
    return this.withData(data, (p, l) => this.c('c64_media_run', kind, p, l, index)) === 1;
  }
  diskInsert(data: Uint8Array): boolean {
    return this.withData(data, (p, l) => this.c('c64_disk_insert', p, l)) === 1;
  }
  diskEject(): void { this.c('c64_disk_eject'); }
  diskDirty(): boolean { return this.c('c64_disk_dirty') === 1; }
  diskWriteProtect(on: boolean): void { this.c('c64_disk_write_protect', on ? 1 : 0); }
  diskExport(g64: boolean): Uint8Array | null {
    return this.c('c64_disk_export', g64 ? 1 : 0) === 1 ? this.dataBuf() : null;
  }
  cartInsert(data: Uint8Array): boolean {
    return this.withData(data, (p, l) => this.c('c64_cart_insert', p, l)) === 1;
  }
  cartEject(): void { this.c('c64_cart_eject'); }
  driveEnable(on: boolean): void { this.c('c64_drive_enable', on ? 1 : 0); }
  snapshotSave(): Uint8Array | null {
    return this.c('c64_snapshot_save') === 1 ? this.dataBuf() : null;
  }
  snapshotLoad(data: Uint8Array): boolean {
    return this.withData(data, (p, l) => this.c('c64_snapshot_load', p, l)) === 1;
  }
  status(): Uint32Array {
    this.c('c64_status_update');
    return new Uint32Array(this.mem(), this.c('c64_status_ptr') >>> 0, 32).slice();
  }
  peek(space: number, addr: number): number { return this.c('c64_peek', space, addr & 0xffff) & 0xff; }
  poke(space: number, addr: number, val: number): void { this.c('c64_poke', space, addr & 0xffff, val & 0xff); }
  disasm(space: number, addr: number, lines: number): { text: string; next: number } {
    const next = this.c('c64_disasm', space, addr & 0xffff, lines) >>> 0;
    return { text: this.text(), next };
  }
  setReg(which: number, val: number): void { this.c('c64_set_reg', which, val); }
  bpAdd(addr: number): void { this.c('c64_bp_add', addr & 0xffff); }
  bpRemove(addr: number): void { this.c('c64_bp_remove', addr & 0xffff); }
  bpClear(): void { this.c('c64_bp_clear'); }
}

/** Lädt und instanziiert das Modul. Fehlende Imports werden durch Stubs ersetzt. */
export async function loadWasmCore(url: string): Promise<WasmCore> {
  let resp: Response;
  try {
    resp = await fetch(url);
  } catch {
    throw new Error('c64.wasm konnte nicht geladen werden. Netzwerk prüfen oder "npm run wasm" ausführen.');
  }
  if (!resp.ok) throw new Error('c64.wasm fehlt (HTTP ' + resp.status + '). Bitte "npm run wasm" ausführen oder ?mock=1 anhängen.');
  const bytes = await resp.arrayBuffer();
  const magic = new Uint8Array(bytes, 0, Math.min(4, bytes.byteLength));
  if (magic.length < 4 || magic[0] !== 0 || magic[1] !== 0x61 || magic[2] !== 0x73 || magic[3] !== 0x6d) {
    throw new Error('c64.wasm ist keine WASM-Datei. Bitte "npm run wasm" ausführen oder ?mock=1 anhängen.');
  }
  const mod = await WebAssembly.compile(bytes);
  const imports: Record<string, Record<string, unknown>> = {};
  for (const imp of WebAssembly.Module.imports(mod)) {
    (imports[imp.module] ??= {})[imp.name] = imp.kind === 'function' ? () => 0 : undefined;
  }
  const inst = await WebAssembly.instantiate(mod, imports as WebAssembly.Imports);
  return new WasmCore(inst.exports as unknown as Exports);
}
