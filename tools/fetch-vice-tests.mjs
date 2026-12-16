// Lädt die passenden VICE-Testprogramme (inkl. Lorenz-Suite) nach testdata/vice.
// Aufruf: node tools/fetch-vice-tests.mjs
import { writeFile, mkdir, access } from 'node:fs/promises';
import { dirname } from 'node:path';
const B = 'https://svn.code.sf.net/p/vice-emu/code/testprogs/';
const out = new URL('../testdata/vice/', import.meta.url);
const enc = (f) => f.split('/').map(encodeURIComponent).join('/');
async function get(f) {
  for (let a = 0; ; a++) {
    try {
      const r = await fetch(B + enc(f), { signal: AbortSignal.timeout(30000) });
      if (r.status === 404) return null;
      if (!r.ok) throw new Error('HTTP ' + r.status);
      return Buffer.from(await r.arrayBuffer());
    } catch (e) { if (a >= 4) throw new Error(f + ': ' + e.message); await new Promise((r) => setTimeout(r, 1500 * (a + 1))); }
  }
}
const list = (await get('testbench/x64sc-testlist.txt')).toString('latin1');
const rows = list.split(/\r?\n/).filter((l) => l.trim() && !l.startsWith('#')).map((l) => {
  const [p, f, type, n, ...opts] = l.split(',');
  return { dir: p.replace(/^\.\.\//, '').replace(/\/*$/, '/'), file: f, type, cycles: +n, opts };
});
const skip = /ntsc|drean|reu|georam|geo512|dtv|plus60|plus256|ramcart|isepic|dqbb|mountp64|mountd81|mounttap/i;
const sel = rows.filter((x) => /^(CPU|CIA|VICII|SID|interrupts|general|drive|C64\/openio)\//.test(x.dir)
  && /^(exitcode|screenshot)$/.test(x.type) && !x.opts.some((o) => skip.test(o.split(':')[0])));
let bytes = 0; const missing = []; const files = new Set();
for (const x of sel) {
  if (x.file) files.add(x.dir + x.file);
  for (const o of x.opts) { const m = /^mount\w+:(.+)/.exec(o); if (m) files.add(x.dir + m[1]); }
  if (x.type === 'screenshot') files.add(x.dir + 'references/' + x.file + '.png');
}
const q = [...files];
await Promise.all(Array.from({ length: 6 }, async () => {
  while (q.length) {
    const f = q.shift(); const u = new URL(enc(f), out);
    try { await access(u); continue; } catch { /* noch nicht geladen */ }
    const d = await get(f);
    if (!d) { missing.push(f); continue; }
    bytes += d.length; await mkdir(new URL('.', u), { recursive: true }); await writeFile(u, d);
  }
}));
await writeFile(new URL('tests.json', out), JSON.stringify(sel, null, 1));
console.log(`${sel.length} Tests, ${files.size - missing.length} Dateien, ${(bytes / 1e6).toFixed(1)} MB geladen, ${missing.length} nicht vorhanden`);
if (missing.length) console.log(missing.slice(0, 20).join('\n'));
