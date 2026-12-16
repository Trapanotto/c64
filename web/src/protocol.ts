// Nachrichten zwischen Hauptthread und Emulator-Worker.

export interface RomSet {
  basic?: Uint8Array;
  kernal?: Uint8Array;
  chargen?: Uint8Array;
  drive?: Uint8Array;
}

export interface DirEntry {
  index: number;
  name: string;
  type: string;
  blocks: number;
}
export interface DirInfo {
  name: string;
  entries: DirEntry[];
}

export interface DisasmLine {
  addr: number;
  bytes: string;
  text: string;
}

export type StepKind = 'insn' | 'cycle' | 'frame';

export type ToWorker =
  | { t: 'init'; wasmUrl: string; mock: boolean; sampleRate: number; roms: RomSet; buffers: ArrayBuffer[]; sid: number; drive: boolean }
  | { t: 'audioPort'; port: MessagePort }
  | { t: 'roms'; roms: RomSet }
  | { t: 'recycle'; buf: ArrayBuffer }
  | { t: 'reset' }
  | { t: 'pause'; on: boolean }
  | { t: 'warp'; on: boolean }
  | { t: 'key'; row: number; col: number; down: boolean }
  | { t: 'restore'; down: boolean }
  | { t: 'joy'; port: number; bits: number }
  | { t: 'sid'; model: number }
  | { t: 'drive'; on: boolean }
  | { t: 'media'; name: string; data: Uint8Array }
  | { t: 'run'; index: number }
  | { t: 'diskEject' }
  | { t: 'cartEject' }
  | { t: 'writeProtect'; on: boolean }
  | { t: 'diskExport'; id: number }
  | { t: 'snapSave'; id: number }
  | { t: 'snapLoad'; data: Uint8Array }
  | { t: 'step'; what: StepKind }
  | { t: 'bp'; op: 'add' | 'remove' | 'clear'; addr: number }
  | { t: 'poke'; space: number; addr: number; val: number }
  | { t: 'setReg'; which: number; val: number }
  | { t: 'req'; id: number; op: 'mem'; space: number; addr: number; len: number }
  | { t: 'req'; id: number; op: 'around'; space: number; pc: number; after: number };

export type FromWorker =
  | { t: 'ready'; mock: boolean }
  | { t: 'fatal'; msg: string }
  | { t: 'notice'; level: 'info' | 'warn' | 'error'; msg: string }
  | { t: 'frame'; buf: ArrayBuffer }
  | { t: 'status'; st: Uint32Array; paused: boolean; warp: boolean; dirty: boolean; diskKind: string; stopped: boolean }
  | { t: 'romResult'; ok: Record<string, boolean> }
  | { t: 'media'; kind: number; name: string; ok: boolean; dir?: DirInfo | null; started?: boolean; inserted?: boolean }
  | { t: 'file'; id: number; name: string; data: Uint8Array | null }
  | { t: 'res'; id: number; data?: Uint8Array; lines?: DisasmLine[] };

export const FRAME_MS = 1000 / 50.12;
