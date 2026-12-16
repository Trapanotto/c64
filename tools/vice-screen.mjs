// Führt ein Testprogramm aus und zeigt Bildschirmtext und CPU-Zustand.
// Aufruf: node tools/vice-screen.mjs <Pfad unter testdata/vice> [Zyklen]
import { readFileSync as rd } from 'node:fs';
const root = new URL('../', import.meta.url);
const x = (await WebAssembly.instantiate(rd(new URL('target/wasm32-unknown-unknown/release/c64_wasm.wasm', root)))).instance.exports;
const give = (d, f) => { const p = x.alloc(d.length); new Uint8Array(x.memory.buffer, p, d.length).set(d); const r = f(p, d.length); x.dealloc(p, d.length); return r; };
x.c64_init(44100);
['basic_generic', 'kernal_generic', 'chargen_openroms'].forEach((n, i) => give(rd(new URL(`roms/open/${n}.rom`, root)), (p, l) => x.c64_set_rom(i, p, l)));
x.c64_reset();
console.log('Start', give(rd(new URL('testdata/vice/' + process.argv[2], root)), (p, l) => x.c64_media_run(1, p, l, 0)));
let left = +(process.argv[3] ?? 20e6);
while (left > 0 && x.c64_test_exit() < 0) { left -= x.c64_run_cycles(Math.min(left, 19656)); x.c64_audio_clear(); }
const base = ((~x.c64_peek(0, 0xdd00) & 3) << 14) | ((x.c64_peek(0, 0xd018) >> 4) << 10);
for (let y = 0; y < 25; y++) { let s = ''; for (let c = 0; c < 40; c++) { const b = x.c64_peek(1, base + y * 40 + c) & 127; s += b === 0 ? '@' : b < 27 ? String.fromCharCode(96 + b) : b > 31 && b < 64 ? String.fromCharCode(b) : b > 64 && b < 91 ? String.fromCharCode(b) : '·'; } if (s.trim()) console.log(s.trimEnd()); }
x.c64_status_update(); const st = new Uint32Array(x.memory.buffer, x.c64_status_ptr(), 32);
console.log('exit', x.c64_test_exit(), 'PC', st[0].toString(16), 'A', st[1].toString(16), 'X', st[2].toString(16), 'Y', st[3].toString(16), '$01', st[8].toString(16), 'jam', st[15]);
