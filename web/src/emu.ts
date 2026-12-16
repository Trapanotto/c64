// Hauptthread-Seite des Emulator-Workers.

import { FB_H, FB_W } from './core';
import type { DisasmLine, FromWorker, RomSet, ToWorker } from './protocol';

export type StatusMsg = Extract<FromWorker, { t: 'status' }>;
export type MediaMsg = Extract<FromWorker, { t: 'media' }>;

export class Emu {
  private worker: Worker;
  private nextId = 1;
  private waiting = new Map<number, (m: FromWorker) => void>();
  onFrame: (buf: ArrayBuffer) => void = () => {};
  onStatus: (s: StatusMsg) => void = () => {};
  onMedia: (m: MediaMsg) => void = () => {};
  onNotice: (level: 'info' | 'warn' | 'error', msg: string) => void = () => {};
  onFatal: (msg: string) => void = () => {};
  onReady: (mock: boolean) => void = () => {};
  onRomResult: (ok: Record<string, boolean>) => void = () => {};

  constructor() {
    this.worker = new Worker(new URL('./worker.ts', import.meta.url), { type: 'module' });
    this.worker.onmessage = (e: MessageEvent<FromWorker>) => this.handle(e.data);
    this.worker.onerror = (e) => this.onFatal('Der Emulator-Worker ist abgestürzt: ' + (e.message || 'unbekannter Fehler') + '. Seite neu laden.');
  }

  private handle(m: FromWorker): void {
    switch (m.t) {
      case 'frame': this.onFrame(m.buf); break;
      case 'status': this.onStatus(m); break;
      case 'media': this.onMedia(m); break;
      case 'notice': this.onNotice(m.level, m.msg); break;
      case 'fatal': this.onFatal(m.msg); break;
      case 'ready': this.onReady(m.mock); break;
      case 'romResult': this.onRomResult(m.ok); break;
      case 'file': case 'res': {
        const w = this.waiting.get(m.id);
        if (w) { this.waiting.delete(m.id); w(m); }
        break;
      }
    }
  }

  send(m: ToWorker, transfer: Transferable[] = []): void {
    this.worker.postMessage(m, transfer);
  }

  init(opts: { wasmUrl: string; mock: boolean; sampleRate: number; roms: RomSet; sid: number; drive: boolean; port: MessagePort | null }): void {
    const buffers = [0, 1, 2, 3].map(() => new ArrayBuffer(FB_W * FB_H));
    this.send({ t: 'init', wasmUrl: opts.wasmUrl, mock: opts.mock, sampleRate: opts.sampleRate, roms: opts.roms, buffers, sid: opts.sid, drive: opts.drive }, buffers);
    if (opts.port) this.send({ t: 'audioPort', port: opts.port }, [opts.port]);
  }

  recycle(buf: ArrayBuffer): void {
    this.send({ t: 'recycle', buf }, [buf]);
  }

  private ask<T extends FromWorker>(make: (id: number) => ToWorker): Promise<T> {
    const id = this.nextId++;
    return new Promise((resolve) => {
      this.waiting.set(id, (m) => resolve(m as T));
      this.send(make(id));
    });
  }

  async readMem(space: number, addr: number, len: number): Promise<Uint8Array> {
    const r = await this.ask<Extract<FromWorker, { t: 'res' }>>((id) => ({ t: 'req', id, op: 'mem', space, addr, len }));
    return r.data ?? new Uint8Array(len);
  }
  async disasmAround(space: number, pc: number, after: number): Promise<DisasmLine[]> {
    const r = await this.ask<Extract<FromWorker, { t: 'res' }>>((id) => ({ t: 'req', id, op: 'around', space, pc, after }));
    return r.lines ?? [];
  }
  async exportDisk(): Promise<{ name: string; data: Uint8Array | null }> {
    const r = await this.ask<Extract<FromWorker, { t: 'file' }>>((id) => ({ t: 'diskExport', id }));
    return { name: r.name, data: r.data };
  }
  async saveSnapshot(): Promise<Uint8Array | null> {
    const r = await this.ask<Extract<FromWorker, { t: 'file' }>>((id) => ({ t: 'snapSave', id }));
    return r.data;
  }
}
