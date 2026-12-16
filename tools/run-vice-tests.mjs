// Führt die VICE-Testprogramme mit dem WASM-Kern aus (parallel in Worker-Threads).
// Aufruf: node tools/run-vice-tests.mjs [Filter] [--verbose]   Ergebnis: target/vice-results.json
import { readFileSync as rd, writeFileSync, existsSync } from 'node:fs';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';
import { availableParallelism } from 'node:os';
import { inflateSync } from 'node:zlib';
import { pathToFileURL } from 'node:url';

const root = new URL('../', import.meta.url);
// Arbeitskopien teilen sich die Testdaten über VICE_DIR; Ergebnisse landen immer in der eigenen Kopie.
const V = process.env.VICE_DIR ? pathToFileURL(process.env.VICE_DIR.replace(/[\\/]*$/, '/')) : new URL('testdata/vice/', root);
const file = (f) => new URL(f.split('/').map(encodeURIComponent).join('/'), V);

/** Kleiner PNG-Leser (8 Bit, nicht interlaced) -> Array aus 0xRRGGBB. */
function png(b) {
  let p = 8, w = 0, h = 0, ct = 0, bd = 0, plte = null; const id = [];
  while (p < b.length) {
    const n = b.readUInt32BE(p), t = b.toString('latin1', p + 4, p + 8), d = b.subarray(p + 8, p + 8 + n);
    if (t === 'IHDR') { w = d.readUInt32BE(0); h = d.readUInt32BE(4); bd = d[8]; ct = d[9]; if (d[12]) throw new Error('interlaced'); }
    else if (t === 'PLTE') plte = d; else if (t === 'IDAT') id.push(d);
    p += 12 + n;
  }
  const ch = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 }[ct];
  const bpp = Math.max(1, (ch * bd) >> 3), st = Math.ceil((w * ch * bd) / 8), raw = inflateSync(Buffer.concat(id));
  const o = Buffer.alloc(st * h);
  for (let y = 0; y < h; y++) {
    const f = raw[y * (st + 1)];
    for (let x = 0; x < st; x++) {
      const a = x >= bpp ? o[y * st + x - bpp] : 0, u = y ? o[(y - 1) * st + x] : 0, c = x >= bpp && y ? o[(y - 1) * st + x - bpp] : 0;
      let q = 0;
      if (f === 1) q = a; else if (f === 2) q = u; else if (f === 3) q = (a + u) >> 1;
      else if (f === 4) { const e = a + u - c, pa = Math.abs(e - a), pb = Math.abs(e - u), pc = Math.abs(e - c); q = pa <= pb && pa <= pc ? a : pb <= pc ? u : c; }
      o[y * st + x] = raw[y * (st + 1) + 1 + x] + q;
    }
  }
  const px = new Uint32Array(w * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    let v;
    if (bd < 8) { const i = (o[y * st + ((x * bd) >> 3)] >> (8 - bd - ((x * bd) & 7))) & ((1 << bd) - 1); v = plte ? plte.readUIntBE(i * 3, 3) : i; }
    else { const i = y * st + x * bpp; v = ct === 3 ? plte.readUIntBE(o[i] * 3, 3) : ch >= 3 ? o.readUIntBE(i, 3) : o[i] * 0x10101; }
    px[y * w + x] = v;
  }
  return { w, h, px };
}

if (isMainThread) {
  const args = process.argv.slice(2), flt = args.find((a) => !a.startsWith('--'));
  const all = JSON.parse(rd(new URL('tests.json', V), 'utf8')).filter((t) => !flt || (t.dir + t.file).includes(flt));
  const res = []; let next = 0; const t0 = Date.now();
  const n = Math.min(availableParallelism(), all.length);
  await Promise.all(Array.from({ length: n }, () => new Promise((ok, no) => {
    const w = new Worker(new URL(import.meta.url), { workerData: 1 });
    const feed = () => { if (next < all.length) w.postMessage(all[next++]); else { w.terminate(); ok(); } };
    w.on('message', (m) => { if (m) res.push(m); feed(); }); w.on('error', no);
  })));
  res.sort((a, b) => a.name.localeCompare(b.name));
  writeFileSync(new URL('target/vice-results.json', root), JSON.stringify(res, null, 1));
  const g = {};
  for (const r of res) { const k = r.name.split('/').slice(0, 2).join('/'); (g[k] ??= { ok: 0, fail: 0, skip: 0 })[r.result]++; }
  const sum = { ok: 0, fail: 0, skip: 0 };
  for (const [k, v] of Object.entries(g)) { for (const x in sum) sum[x] += v[x]; console.log(`${k.padEnd(32)} ok ${String(v.ok).padStart(4)}  Fehler ${String(v.fail).padStart(4)}  ausgelassen ${String(v.skip).padStart(4)}`); }
  console.log(`\nGesamt: ${sum.ok} bestanden, ${sum.fail} Fehler, ${sum.skip} ausgelassen, ${((Date.now() - t0) / 1000).toFixed(0)} s`);
  if (args.includes('--verbose')) for (const r of res) if (r.result === 'fail') console.log(`${r.name}  ${r.why}`);
} else {
  const { instance } = await WebAssembly.instantiate(rd(new URL('target/wasm32-unknown-unknown/release/c64_wasm.wasm', root)));
  const x = instance.exports;
  const give = (d, f) => { const p = x.alloc(d.length); new Uint8Array(x.memory.buffer, p, d.length).set(d); const r = f(p, d.length); x.dealloc(p, d.length); return r; };
  const user = (n, free) => { const u = new URL('roms/user/' + n, root); return rd(existsSync(u) ? u : new URL('roms/open/' + free, root)); };
  const own = existsSync(new URL('roms/user/kernal.rom', root)) && existsSync(new URL('roms/user/basic.rom', root));
  const roms = [own ? user('basic.rom') : rd(new URL('roms/open/basic_generic.rom', root)), own ? user('kernal.rom') : rd(new URL('roms/open/kernal_generic.rom', root)), user('chargen.rom', 'chargen_openroms.rom')];
  const drv = new URL('roms/user/1541.rom', root), hasDrv = existsSync(drv);
  const run = (t) => {
    const opt = (k) => t.opts.find((o) => o.startsWith(k + ':'))?.slice(k.length + 1);
    const name = t.dir + (t.file || opt('mountcrt') || '') + (t.opts.includes('sid-new') ? ' [8580]' : '') + (t.type === 'screenshot' ? ' [Bild]' : '');
    const skip = (why) => ({ name, result: 'skip', why });
    if (t.opts.includes('cia-new') || t.opts.includes('vicii-new')) return skip('andere Chipversion');
    if ((t.dir.startsWith('drive/') || opt('mountd64') || opt('mountg64')) && !hasDrv) return skip('braucht 1541-ROM');
    if (t.file && !existsSync(file(t.dir + t.file))) return skip('Datei fehlt');
    x.c64_init(44100);
    roms.forEach((r, i) => give(r, (p, n) => x.c64_set_rom(i, p, n)));
    if (hasDrv) give(rd(drv), (p, n) => x.c64_set_rom(3, p, n));
    x.c64_set_sid_model(t.opts.includes('sid-new') ? 1 : 0);
    x.c64_reset();
    const crt = opt('mountcrt'), dsk = opt('mountd64') ?? opt('mountg64');
    if (dsk && !give(rd(file(t.dir + dsk)), (p, n) => x.c64_disk_insert(p, n))) return { name, result: 'fail', why: 'Disk nicht lesbar' };
    if (crt) { if (!give(rd(file(t.dir + crt)), (p, n) => x.c64_cart_insert(p, n))) return skip('Modultyp nicht unterstützt'); }
    if (t.file) { const d = rd(file(t.dir + t.file)); if (!give(d, (p, n) => x.c64_media_run(1, p, n, 0))) return { name, result: 'fail', why: 'Start fehlgeschlagen' }; }
    let left = t.cycles, code = -1;
    while (left > 0) {
      left -= x.c64_run_cycles(Math.min(left, 19656)); x.c64_audio_clear();
      code = x.c64_test_exit();
      if (code >= 0 && t.type === 'exitcode') break;
    }
    const exp = opt('expect');
    if (t.type === 'exitcode') {
      const got = code < 0 ? 'timeout' : code === 0 ? 'ok' : 'error';
      const ok = got === (exp ?? 'ok');
      return { name, result: ok ? 'ok' : 'fail', why: ok ? '' : code < 0 ? 'keine Antwort' : 'meldet Fehler ' + code.toString(16) };
    }
    const ref = file(t.dir + 'references/' + t.file + '.png');
    if (!existsSync(ref)) return skip('Referenzbild fehlt');
    x.c64_run_frame();
    const im = png(rd(ref));
    if (im.w !== 384 || im.h !== 272) return skip('Bildformat ' + im.w + 'x' + im.h);
    const fb = new Uint8Array(x.memory.buffer, x.c64_frame_ptr(), 504 * 312);
    // Paletten der Referenzen unterscheiden sich: jede Referenzfarbe ihrem häufigsten Farbindex zuordnen, jeden Index nur einmal.
    let best = null;
    for (const dy of [16, 15]) {
      const cnt = new Map();
      for (let y = 0; y < 272; y++) for (let c = 0; c < 384; c++) { const k = im.px[y * 384 + c] * 16 + fb[(y + dy) * 504 + c + 92]; cnt.set(k, (cnt.get(k) ?? 0) + 1); }
      const rs = new Set(), is = new Set(); let same = 0;
      for (const [k, n] of [...cnt].sort((a, b) => b[1] - a[1])) { const i = k % 16, r = (k - i) / 16; if (rs.has(r) || is.has(i)) continue; rs.add(r); is.add(i); same += n; }
      const bad = 384 * 272 - same;
      if (!best || bad < best.bad) best = { bad, dy };
    }
    const ok = best.bad === 0;
    return { name, result: ok ? 'ok' : 'fail', why: ok ? '' : best.bad + ' Pixel anders', bad: best.bad, dy: best.dy };
  };
  parentPort.on('message', (t) => {
    let r; try { r = run(t); } catch (e) { r = { name: t.dir + t.file, result: 'fail', why: 'Absturz: ' + e.message }; }
    parentPort.postMessage(r);
  });
  parentPort.postMessage(null);
}
