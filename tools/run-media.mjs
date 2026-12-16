// Startet ein Medium ohne Browser, spielt Eingaben ab und speichert Bilder.
// Aufruf: node tools/run-media.mjs <Datei.crt|.prg> <Ausgabeordner> <Schritte...>
// Schritte: f<Bilder> laufen | j<Port>:<Bits> Joystick | k<Zeile>,<Spalte>,<0|1> Taste | s<Name> Bild | t Status
import { readFileSync as rd, writeFileSync, existsSync } from 'node:fs';
import { deflateSync, crc32 } from 'node:zlib';
const root = new URL('../', import.meta.url);
const x = (await WebAssembly.instantiate(rd(new URL('target/wasm32-unknown-unknown/release/c64_wasm.wasm', root)))).instance.exports;
const give = (d, f) => { const p = x.alloc(d.length); new Uint8Array(x.memory.buffer, p, d.length).set(d); const r = f(p, d.length); x.dealloc(p, d.length); return r; };
const [file, out, ...steps] = process.argv.slice(2);
x.c64_init(44100);
const own = !process.env.OPEN_ROMS && existsSync(new URL('roms/user/kernal.rom', root));
(own ? ['user/basic', 'user/kernal', 'user/chargen'] : ['open/basic_generic', 'open/kernal_generic', 'open/chargen_openroms'])
  .forEach((n, i) => give(rd(new URL(`roms/${n}.rom`, root)), (p, l) => x.c64_set_rom(i, p, l)));
x.c64_reset();
const d = rd(file);
console.log('geladen', /\.crt$/i.test(file) ? give(d, (p, l) => x.c64_cart_insert(p, l)) : give(d, (p, l) => x.c64_media_run(1, p, l, 0)));
const PAL = [0x000000, 0xffffff, 0x813338, 0x75cec8, 0x8e3c97, 0x56ac4d, 0x2e2c9b, 0xedf171, 0x8e5029, 0x553800, 0xc46c71, 0x4a4a4a, 0x7b7b7b, 0xa9ff9f, 0x706deb, 0xb2b2b2];
function shot(name) {
  const fb = new Uint8Array(x.memory.buffer, x.c64_frame_ptr(), 504 * 312), raw = Buffer.alloc(272 * (1 + 384 * 3));
  for (let y = 0; y < 272; y++) for (let c = 0; c < 384; c++) raw.writeUIntBE(PAL[fb[(y + 16) * 504 + c + 92]], y * 1153 + 1 + c * 3, 3);
  const ch = (t, b) => { const o = Buffer.alloc(12 + b.length); o.writeUInt32BE(b.length); o.write(t, 4, 'latin1'); b.copy(o, 8); o.writeUInt32BE(crc32(o.subarray(4, 8 + b.length)), 8 + b.length); return o; };
  const h = Buffer.alloc(13); h.writeUInt32BE(384); h.writeUInt32BE(272, 4); h[8] = 8; h[9] = 2;
  writeFileSync(`${out}/${name}.png`, Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), ch('IHDR', h), ch('IDAT', deflateSync(raw)), ch('IEND', Buffer.alloc(0))]));
}
let n = 0;
for (const s of steps) {
  const a = s.slice(1);
  if (s[0] === 'f') { for (let i = 0; i < +a; i++) { x.c64_run_frame(); x.c64_audio_clear(); n++; } }
  else if (s[0] === 'j') { const [p, b] = a.split(':').map(Number); x.c64_joystick(p, b); }
  else if (s[0] === 'k') x.c64_key(...a.split(',').map(Number));
  else if (s[0] === 's') shot(a);
  else if (s[0] === 't') {
    x.c64_status_update(); const v = new Uint32Array(x.memory.buffer, x.c64_status_ptr(), 32), h = (i) => v[i].toString(16);
    const p = (q) => x.c64_peek(0, q).toString(16).padStart(2, '0');
    console.log(`Bild ${n} PC ${h(0)} A ${h(1)} X ${h(2)} Y ${h(3)} SP ${h(4)} P ${h(5)} $01 ${h(8)} jam ${v[15]} D011 ${p(0xd011)} D012 ${p(0xd012)} D016 ${p(0xd016)} D018 ${p(0xd018)} D021 ${p(0xd021)} DC00 ${p(0xdc00)} DC01 ${p(0xdc01)} DC02 ${p(0xdc02)} DC03 ${p(0xdc03)}`);
  }
}
if (process.env.FIND_INPUT) for (let a = 0x200; a < 0xfffd; a++) { // Zugriffe auf $DC00-$DC03 im RAM
  const b = (i) => x.c64_peek(1, a + i);
  if (b(2) === 0xdc && b(1) < 4 && [0xad, 0xae, 0xac, 0x2d, 0xcd, 0x8d, 0x8e, 0x8c, 0x2c].includes(b(0))) { x.c64_disasm(1, a, 5); console.log(Buffer.from(x.memory.buffer, x.c64_text_ptr(), x.c64_text_len()).toString().replace(/\n/g, ' | ')); }
}
