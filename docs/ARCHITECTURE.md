# Architektur und Schnittstellenvertrag

PAL-C64 (6569, 6510, 2x 6526, 6581/8580) mit 1541, zyklengenau. Rust-Kern -> WASM, Oberfläche in TypeScript.
Takt: 985248 Hz, 63 Zyklen/Zeile, 312 Zeilen. Keine externen Rust-Crates. Kein `unsafe` außer in `c64-wasm`.
Öffentliche Signaturen hier sind verbindlich; weitere `pub`-Helfer sind erlaubt.

## Reihenfolge eines Taktzyklus (c64-machine)
1. `vic.tick(mem)` – Phi1-Zugriff, ggf. Phi2-Zugriff, 8 Pixel, BA und IRQ aktualisieren
2. `cia1.tick()`, `cia2.tick()` – Timer, IRQ-Leitungen
3. `cpu.set_irq(vic.irq() || cia1.irq() || cart)`, `cpu.set_nmi(cia2.irq() || restore)`
4. `cpu.tick(bus, rdy = vic.ba())` – genau ein Buszugriff
5. `sid.tick()`
6. 1541 anteilig (1 MHz gegen 985248 Hz, Akkumulator). Das Laufwerk sieht dabei die C64-Ausgänge (CIA2 PA) vom
   Stand VOR dem CPU-Zugriff dieses Zyklus: ein Schreibzugriff auf $DD00 in Zyklus n wirkt erst in den Laufwerkstakten
   von Zyklus n+1, Laufwerksausgaben sind für den C64 ab Zyklus n+1 sichtbar. IEC-Leitungen danach neu berechnen.

Registerzugriffe der CPU liegen also NACH dem tick der Chips im selben Zyklus. Jeder Chip modelliert
seine internen Verzögerungen (z. B. CIA-Interrupt einen Zyklus nach Unterlauf) relativ zu dieser Reihenfolge.
Alle Leitungen sind als `bool` = "aktiv" modelliert (`irq() == true` heißt: Leitung auf Low gezogen). Ausnahme `ba()`: `true` = Bus frei.

## c64-common
`Bus`, `VicMem`, `Snap`, `Snapper`, `impl_snap!`. Jeder Chip implementiert `Snap` für den kompletten Zustand
(auch Pipeline-Zustand), sodass Weiterlaufen nach dem Laden bitgenau identisch ist. Nicht: Framebuffer, ROMs.

## c64-cpu
```rust
pub struct Cpu { pub a:u8, pub x:u8, pub y:u8, pub s:u8, pub p:u8, pub pc:u16, .. }  // Snap
impl Cpu {
  pub fn new() -> Self;
  pub fn reset(&mut self);                       // startet die 7-Zyklen-Resetsequenz, PC aus $FFFC
  pub fn tick(&mut self, bus: &mut impl Bus, rdy: bool); // rdy=false haelt nur Lesezyklen an
  pub fn set_irq(&mut self, active: bool);       // Pegel
  pub fn set_nmi(&mut self, active: bool);       // Flanke wird intern erkannt
  pub fn set_so(&mut self);                      // SO-Pin-Flanke: setzt V (1541 Byte-Ready)
  pub fn at_instruction_start(&self) -> bool;    // naechster tick holt einen Opcode
  pub fn jammed(&self) -> bool;
  pub fn set_pc(&mut self, pc: u16);             // nur an Instruktionsgrenze
}
pub fn disassemble(read: &mut dyn FnMut(u16)->u8, addr: u16) -> (String, u8); // Text, Laenge; illegale Opcodes mit '*'
```
Der Prozessorport $00/$01 gehört NICHT hierher, sondern in c64-machine.

## c64-vic
```rust
pub const FB_W: usize = 504; pub const FB_H: usize = 312;
pub struct Vic { .. }                            // Snap
impl Vic {
  pub fn new() -> Self; pub fn reset(&mut self);
  pub fn tick(&mut self, mem: &mut impl VicMem);
  pub fn ba(&self) -> bool; pub fn irq(&self) -> bool;
  pub fn read(&mut self, reg: u8) -> u8;         // reg 0..=0x3f, mit Seiteneffekten
  pub fn peek(&self, reg: u8) -> u8;             // ohne Seiteneffekte
  pub fn write(&mut self, reg: u8, val: u8);
  pub fn framebuffer(&self) -> &[u8];            // FB_W*FB_H Farbindizes 0..15, letztes FERTIGES Bild
  pub fn take_frame(&mut self) -> bool;          // einmal true nach jedem Bildende
  pub fn raster(&self) -> u16; pub fn cycle(&self) -> u8; // 0..311, 1..63 (zuletzt ausgefuehrter Zyklus)
  pub fn last_phi1(&self) -> u8;                 // fuer offenen Bus
  pub fn set_lightpen(&mut self, low: bool);
}
```
Spalte c im Framebuffer = (Zyklus-1)*8 + Pixel; Sprite-X = (c + 404) mod 504. Anzeigefenster (40 Spalten): Spalte 124..443, Zeilen 51..250.

## c64-cia
```rust
pub struct Cia { .. }                            // Snap; 6526 (alt), tick/read/write
impl Cia {
  pub fn new() -> Self; pub fn reset(&mut self);
  pub fn tick(&mut self); pub fn irq(&self) -> bool;
  pub fn read(&mut self, reg: u8, pa_in: u8, pb_in: u8) -> u8; // *_in: Pegel von aussen (Pull-up=1)
  pub fn peek(&self, reg: u8, pa_in: u8, pb_in: u8) -> u8;
  pub fn write(&mut self, reg: u8, val: u8);
  pub fn pa_out(&self) -> u8; pub fn pb_out(&self) -> u8;      // PR | !DDR, PB inkl. PB6/PB7-Timerausgang
  pub fn set_flag(&mut self, low: bool);         // fallende Flanke -> ICR Bit 4
  pub fn set_tod_hz(&mut self, hz: u32);         // Netzfrequenz 50/60; TOD intern aus 985248-Hz-Takt
}
```

## c64-sid
```rust
#[derive(Clone,Copy,PartialEq)] pub enum SidModel { Mos6581, Mos8580 }
pub struct Sid { .. }                            // Snap
impl Sid {
  pub fn new(model: SidModel, sample_rate: f64) -> Self; pub fn reset(&mut self);
  pub fn set_model(&mut self, m: SidModel); pub fn set_sample_rate(&mut self, hz: f64);
  pub fn tick(&mut self);                        // 1 Zyklus Oszillatoren, Huellkurven, Filter
  pub fn read(&mut self, reg: u8) -> u8; pub fn peek(&self, reg: u8) -> u8; // reg 0..=0x1f
  pub fn write(&mut self, reg: u8, val: u8);
  pub fn set_paddles(&mut self, x: u8, y: u8);
  pub fn samples(&self) -> &[f32]; pub fn clear_samples(&mut self); // Mono -1..1, bandbegrenzt resampelt
}
```

## c64-drive
```rust
#[derive(Clone,Copy,PartialEq,Debug)] pub enum DiskError { UnknownFormat, BadSize, BadData }
pub struct Drive { .. }                          // Snap (inkl. Disk-Inhalt, ohne ROM)
impl Drive {
  pub fn new() -> Self; pub fn reset(&mut self);
  pub fn set_rom(&mut self, rom: &[u8]) -> bool; // 16384 Byte; ohne ROM bleibt das Laufwerk stumm
  pub fn has_rom(&self) -> bool;
  pub fn insert(&mut self, data: &[u8]) -> Result<(), DiskError>; // D64 (35/40 Spuren, mit/ohne Fehlerbytes) oder G64
  pub fn eject(&mut self); pub fn has_disk(&self) -> bool;
  pub fn set_write_protect(&mut self, on: bool);
  pub fn export_d64(&self) -> Option<Vec<u8>>; pub fn export_g64(&self) -> Option<Vec<u8>>;
  pub fn dirty(&self) -> bool;
  pub fn tick(&mut self, atn: bool, clk: bool, data: bool); // 1 Zyklus @1 MHz; true = Leitung low (aktiv), Summe aller Teilnehmer
  pub fn clk_out(&self) -> bool; pub fn data_out(&self) -> bool; // true = Laufwerk zieht low (inkl. ATN-Acknowledge-Logik)
  pub fn led(&self) -> bool; pub fn motor(&self) -> bool; pub fn half_track(&self) -> u8;
  pub fn cpu(&self) -> &Cpu; pub fn peek(&self, addr: u16) -> u8;
}
```
Geräteadresse 8. Echte GCR-Bitströme, Bitraten je Zone, Byte-Ready über SO, VIA 6522 x2 zyklengenau.
Speicher: RAM bei A11=A12=0 (gespiegelt bis $7FFF), VIA1 $1800/VIA2 $1C00 mit Spiegeln, sonst offener Bus
(letzter Datenbuswert); `drive::decode(addr)` liefert den Bereich. Schrittmotor: Kopf folgt der Spulenphase
mit `drive::STEP_CYCLES` Verzögerung je Halbspur. D64 wird wie in VICE in GCR gewandelt (Lücken, Spurversatz,
Fehlercodes).

## c64-media (ohne Abhängigkeiten)
```rust
#[derive(Clone,Copy,PartialEq,Debug)] pub enum Kind { Prg, P00, T64, D64, G64, Crt, Unknown }
pub fn detect(name: &str, data: &[u8]) -> Kind;  // Magic vor Endung
#[derive(Clone,PartialEq,Debug)] pub struct Entry { pub name: Vec<u8>/*PETSCII ohne $A0*/, pub kind: u8 /*0 DEL 1 SEQ 2 PRG 3 USR 4 REL*/, pub blocks: u16, pub index: usize }
pub fn d64_directory(data:&[u8]) -> Option<(Vec<u8>/*Diskname*/, Vec<Entry>)>;
pub fn d64_file(data:&[u8], index: usize) -> Option<Vec<u8>>;      // inkl. 2 Byte Ladeadresse
pub fn t64_directory(data:&[u8]) -> Option<Vec<Entry>>; pub fn t64_file(data:&[u8], index: usize) -> Option<Vec<u8>>; // inkl. Ladeadresse
pub fn p00_prg(data:&[u8]) -> Option<Vec<u8>>;
pub struct Chip { pub bank: u16, pub addr: u16, pub rom: bool, pub data: Vec<u8> }
pub struct Crt { pub hw: u16, pub exrom: bool, pub game: bool /* Pegel, true=high */, pub name: String, pub chips: Vec<Chip> }
pub fn parse_crt(data:&[u8]) -> Option<Crt>;
pub fn petscii_to_string(b: &[u8]) -> String;
```
Alle Parser: niemals panic bei kaputten Daten, keine Endlosschleifen bei zyklischen Ketten.

## c64-wasm (rohe C-ABI, kein wasm-bindgen)
Zeiger sind Offsets im WASM-Speicher. Nach jedem Aufruf kann der Speicher gewachsen sein: Views neu anlegen.
Rückgabe `i32`: 1 = ok, 0 = Fehler/nein, sofern nicht anders angegeben.
```
alloc(len)->ptr            dealloc(ptr,len)
c64_init(sample_rate:f64)                     einmalig, danach sind alle anderen gueltig
c64_set_rom(kind,ptr,len)->i32                kind 0 BASIC 8K, 1 KERNAL 8K, 2 Zeichen 4K, 3 1541 16K; danach c64_reset noetig
c64_reset()                                   Hard-Reset
c64_run_frame()->i32                          laeuft bis Bildende; 1 = Bild fertig, 0 = Haltepunkt erreicht
c64_run_cycles(n)->u32                        ausgefuehrte Zyklen (weniger bei Haltepunkt)
c64_step()                                    eine CPU-Instruktion
c64_frame_ptr()->ptr                          504*312 Byte Farbindizes
c64_audio_ptr()->ptr  c64_audio_len()->u32 (Anzahl f32)  c64_audio_clear()  c64_set_sample_rate(hz:f64)
c64_set_sid_model(m)                          0 = 6581, 1 = 8580
c64_key(row,col,down)                         Matrix: row = PA-Bit (CIA1), col = PB-Bit
c64_restore(down)
c64_joystick(port,bits)                       port 1|2; Bits 0 hoch 1 runter 2 links 3 rechts 4 Feuer, 1 = gedrueckt
c64_media_detect(name_ptr,name_len,ptr,len)->i32   0 unbekannt 1 PRG 2 P00 3 T64 4 D64 5 G64 6 CRT
c64_media_dir(kind,ptr,len)->i32              D64/T64-Verzeichnis als JSON in den Textpuffer: {"name":"..","entries":[{"index":0,"name":"..","type":"PRG","blocks":1}]}
c64_media_run(kind,ptr,len,index)->i32        PRG/P00/T64/D64-Datei direkt in den Speicher und RUN; setzt vorher zurueck
c64_disk_insert(ptr,len)->i32  c64_disk_eject()  c64_disk_dirty()->i32  c64_disk_write_protect(on)
c64_disk_export(g64)->i32                     Ergebnis im Datenpuffer
c64_cart_insert(ptr,len)->i32  c64_cart_eject()    beide mit Reset
c64_drive_enable(on)                          abschaltbar, spart Rechenzeit
c64_snapshot_save()->i32                      Ergebnis im Datenpuffer
c64_snapshot_load(ptr,len)->i32
c64_text_ptr()->ptr  c64_text_len()->u32      UTF-8-Textpuffer
c64_data_ptr()->ptr  c64_data_len()->u32      Binaerpuffer
c64_status_ptr()->ptr                         32 u32, siehe unten; vorher c64_status_update() rufen
c64_status_update()
c64_peek(space,addr)->u8                      space 0 CPU-Sicht, 1 RAM, 2 1541; ohne Seiteneffekte
c64_poke(space,addr,val)                      space 0 oder 1
c64_disasm(space,addr,lines)->u32             Text: je Zeile "ADDR<TAB>BYTES<TAB>MNEMONIC\n"; Rueckgabe: Folgeadresse
c64_set_reg(which,val)                        0 PC 1 A 2 X 3 Y 4 SP 5 P
c64_test_exit()->i32                          letzter Wert in $D7FF (VICE-Testprogramme), sonst -1
c64_bp_add(addr) c64_bp_remove(addr) c64_bp_clear()  Ausfuehrungs-Haltepunkte der C64-CPU
```
Status-u32: 0 PC, 1 A, 2 X, 3 Y, 4 SP, 5 P, 6 Rasterzeile, 7 VIC-Zyklus, 8 Port $01, 9 IRQ, 10 NMI, 11 BA,
12 Zyklen low, 13 Zyklen high, 14 an Instruktionsgrenze, 15 CPU jammed, 16 1541-PC, 17 1541-A, 18 X, 19 Y, 20 SP, 21 P,
22 LED, 23 Motor, 24 Halbspur, 25 Disk eingelegt, 26 1541-ROM vorhanden, 27 1541 aktiv, 28 Cartridge eingelegt.

## web
Vite + TypeScript ohne Framework. Emulator im Web Worker, Ton per AudioWorklet (MessagePort, kein SharedArrayBuffer),
Bild per WebGL2 (Farbindizes -> Palette -> CRT-Shader). `web/public/c64.wasm` und `web/public/roms/open/*` werden vom Build-Skript kopiert.
