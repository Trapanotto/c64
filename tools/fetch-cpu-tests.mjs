// Laedt von jeder Opcode-Datei der SingleStepTests/65x02 (MIT) nur den Anfang
// und behaelt die ersten vollstaendigen Testfaelle. Aufruf: node tools/fetch-cpu-tests.mjs
import { writeFile, mkdir } from 'node:fs/promises';
const out = new URL('../testdata/cpu/', import.meta.url);
await mkdir(out, { recursive: true });
const ops = Array.from({ length: 256 }, (_, i) => i.toString(16).padStart(2, '0'));
const BYTES = 150000;
let total = 0, cases = 0;
async function one(op) {
  const url = `https://raw.githubusercontent.com/SingleStepTests/65x02/main/6502/v1/${op}.json`;
  for (let a = 0; ; a++) {
    try {
      const r = await fetch(url, { headers: { Range: `bytes=0-${BYTES - 1}`, 'Accept-Encoding': 'identity' } });
      if (r.status !== 206) { await r.body?.cancel(); throw new Error(`HTTP ${r.status}`); }
      const t = await r.text(); total += t.length;
      const list = [];
      let depth = 0, start = -1, str = false;
      for (let i = t.indexOf('[') + 1; i < t.length; i++) {
        const c = t[i];
        if (c === '"') str = !str;
        else if (!str && c === '{') { if (depth++ === 0) start = i; }
        else if (!str && c === '}') { if (--depth === 0) list.push(JSON.parse(t.slice(start, i + 1))); }
      }
      if (!list.length) throw new Error('keine Faelle');
      cases += list.length;
      await writeFile(new URL(`${op}.json`, out), '[\n' + list.map(x => JSON.stringify(x)).join(',\n') + '\n]\n');
      return;
    } catch (e) { if (a >= 4) throw new Error(`${op}: ${e.message}`); await new Promise(r => setTimeout(r, 1000 * (a + 1))); }
  }
}
const q = [...ops];
await Promise.all(Array.from({ length: 8 }, async () => { while (q.length) await one(q.shift()); }));
console.log(`${ops.length} Dateien, ${cases} Faelle, ${(total / 1e6).toFixed(1)} MB geladen`);
