// Einstellungen (localStorage) und IndexedDB-Ablage.

export interface Effect { on: boolean; v: number }
export interface Settings {
  volume: number;
  muted: boolean;
  sid: 0 | 1;
  joyPort: 1 | 2;
  kbJoy: 'off' | 'cursor' | 'numpad';
  keymap: 'symbolic' | 'positional';
  trueDrive: boolean;
  theme: 'auto' | 'light' | 'dark';
  touch: 'auto' | 'on' | 'off';
  debugOpen: boolean;
  crt: boolean;
  fx: { scan: Effect; pal: Effect; blur: Effect; mask: Effect; curve: Effect };
}

export const DEFAULT_SETTINGS: Settings = {
  volume: 0.7,
  muted: false,
  sid: 0,
  joyPort: 2,
  kbJoy: 'numpad',
  keymap: 'symbolic',
  trueDrive: true,
  theme: 'auto',
  touch: 'auto',
  debugOpen: false,
  crt: true,
  fx: {
    scan: { on: true, v: 0.35 },
    pal: { on: true, v: 0.6 },
    blur: { on: false, v: 0.3 },
    mask: { on: false, v: 0.3 },
    curve: { on: false, v: 0.3 },
  },
};

const KEY = 'c64web.settings.v1';

function merge<T>(base: T, over: unknown): T {
  if (typeof base !== 'object' || base === null || typeof over !== 'object' || over === null) {
    return (typeof over === typeof base && over !== undefined ? over : base) as T;
  }
  const out: Record<string, unknown> = {};
  for (const k of Object.keys(base as Record<string, unknown>)) {
    out[k] = merge((base as Record<string, unknown>)[k], (over as Record<string, unknown>)[k]);
  }
  return out as T;
}

export function loadSettings(): Settings {
  try {
    const raw = localStorage.getItem(KEY);
    if (raw) return merge(DEFAULT_SETTINGS, JSON.parse(raw));
  } catch { /* defekt oder gesperrt: Standardwerte */ }
  return structuredClone(DEFAULT_SETTINGS);
}

export function saveSettings(s: Settings): void {
  try {
    localStorage.setItem(KEY, JSON.stringify(s));
  } catch { /* Speicher gesperrt: Einstellungen gelten nur für diese Sitzung */ }
}

// ---- IndexedDB ----
const DB_NAME = 'c64web';
let dbp: Promise<IDBDatabase> | null = null;

function db(): Promise<IDBDatabase> {
  if (!dbp) {
    dbp = new Promise((resolve, reject) => {
      if (typeof indexedDB === 'undefined') { reject(new Error('IndexedDB ist in diesem Browser nicht verfügbar.')); return; }
      const req = indexedDB.open(DB_NAME, 1);
      req.onupgradeneeded = () => {
        req.result.createObjectStore('roms');
        req.result.createObjectStore('states');
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(new Error('Der lokale Speicher ist nicht nutzbar (privater Modus?). Ohne ihn gehen ROMs und Zustände nach dem Schließen verloren.'));
    });
    dbp.catch(() => { dbp = null; });
  }
  return dbp;
}

async function tx<T>(store: string, mode: IDBTransactionMode, fn: (s: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  const d = await db();
  return new Promise((resolve, reject) => {
    const t = d.transaction(store, mode);
    const r = fn(t.objectStore(store));
    t.oncomplete = () => resolve(r.result);
    t.onerror = () => reject(t.error ?? new Error('Speicherfehler'));
    t.onabort = () => reject(t.error ?? new Error('Speicher voll oder gesperrt'));
  });
}

export const kvGet = <T>(store: 'roms' | 'states', key: string | number) => tx<T | undefined>(store, 'readonly', (s) => s.get(key));
export const kvPut = (store: 'roms' | 'states', key: string | number, val: unknown) => tx(store, 'readwrite', (s) => s.put(val, key));
export const kvDel = (store: 'roms' | 'states', key: string | number) => tx(store, 'readwrite', (s) => s.delete(key));
export const kvKeys = (store: 'roms' | 'states') => tx<IDBValidKey[]>(store, 'readonly', (s) => s.getAllKeys());
