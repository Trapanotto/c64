//! End-to-end tests with small hand-assembled 6502 test ROMs (no Commodore ROM involved).

use c64_common::{Snap, Snapper};
use c64_drive::disk::{gcr_decode, gcr_encode, sectors_per_track};
use c64_drive::Drive;
use std::collections::HashMap;

/// Minimal assembler: absolute/relative label fixups.
struct Asm {
    org: u16,
    code: Vec<u8>,
    labels: HashMap<&'static str, u16>,
    fix: Vec<(usize, &'static str, bool)>,
}

impl Asm {
    fn new(org: u16) -> Self { Asm { org, code: vec![], labels: HashMap::new(), fix: vec![] } }
    fn pc(&self) -> u16 { self.org + self.code.len() as u16 }
    fn l(&mut self, name: &'static str) -> &mut Self { let pc = self.pc(); self.labels.insert(name, pc); self }
    fn b(&mut self, bytes: &[u8]) -> &mut Self { self.code.extend_from_slice(bytes); self }
    fn imm(&mut self, op: u8, v: u8) -> &mut Self { self.b(&[op, v]) }
    fn abs(&mut self, op: u8, a: u16) -> &mut Self { self.b(&[op, a as u8, (a >> 8) as u8]) }
    fn br(&mut self, op: u8, target: &'static str) -> &mut Self {
        self.code.push(op);
        self.fix.push((self.code.len(), target, true));
        self.code.push(0);
        self
    }
    fn jmp(&mut self, target: &'static str) -> &mut Self {
        self.code.push(0x4C);
        self.fix.push((self.code.len(), target, false));
        self.code.extend_from_slice(&[0, 0]);
        self
    }
    fn finish(&mut self) -> Vec<u8> {
        for &(pos, name, rel) in &self.fix {
            let t = self.labels[name];
            if rel {
                let d = t as i32 - (self.org as i32 + pos as i32 + 1);
                assert!((-128..=127).contains(&d), "branch to {name} out of range");
                self.code[pos] = d as i8 as u8;
            } else {
                self.code[pos] = t as u8;
                self.code[pos + 1] = (t >> 8) as u8;
            }
        }
        self.code.clone()
    }
}

// opcodes
const SEI: u8 = 0x78; const CLI: u8 = 0x58; const CLD: u8 = 0xD8; const TXS: u8 = 0x9A; const CLV: u8 = 0xB8;
const LDA_I: u8 = 0xA9; const LDX_I: u8 = 0xA2; const LDY_I: u8 = 0xA0; const CMP_I: u8 = 0xC9;
const CPX_I: u8 = 0xE0; const CPY_I: u8 = 0xC0;
const LDA_A: u8 = 0xAD; const STA_A: u8 = 0x8D; const BIT_A: u8 = 0x2C; const INC_A: u8 = 0xEE;
const LDA_AY: u8 = 0xB9; const STA_AY: u8 = 0x99; const CMP_AX: u8 = 0xDD;
const INX: u8 = 0xE8; const INY: u8 = 0xC8; const DEX: u8 = 0xCA; const RTI: u8 = 0x40;
const BMI: u8 = 0x30; const BVC: u8 = 0x50; const BNE: u8 = 0xD0;

fn build_rom(code: &[u8], tables: &[(u16, &[u8])], irq: Option<u16>) -> Vec<u8> {
    let mut rom = vec![0xEAu8; 16384];
    rom[..code.len()].copy_from_slice(code);
    for &(addr, t) in tables {
        let o = (addr - 0xC000) as usize;
        rom[o..o + t.len()].copy_from_slice(t);
    }
    rom[0x3FFC] = 0x00; rom[0x3FFD] = 0xC0;
    let irq = irq.unwrap_or(0xC000);
    rom[0x3FFE] = irq as u8; rom[0x3FFF] = (irq >> 8) as u8;
    rom
}

/// Common init: motor on, LED on, phase 3, zone 2 (track 18), SOE high, read mode, PA latching.
fn init(a: &mut Asm) {
    a.b(&[SEI, CLD]).imm(LDX_I, 0xFF).b(&[TXS]);
    // Motor on, stepper coil 2 = the head position on track 18 (half track 36).
    a.imm(LDA_I, 0x4E).abs(STA_A, 0x1C00).imm(LDA_I, 0x6F).abs(STA_A, 0x1C02);
    a.imm(LDA_I, 0xEE).abs(STA_A, 0x1C0C);
    a.imm(LDA_I, 0x01).abs(STA_A, 0x1C0B);
}

fn make_d64() -> Vec<u8> {
    let n: usize = (1..=35).map(|t| sectors_per_track(t) as usize).sum();
    let mut d: Vec<u8> = (0..n * 256).map(|i| (i % 251) as u8 ^ (i / 256) as u8).collect();
    let bam = (1..18).map(|t| sectors_per_track(t) as usize).sum::<usize>() * 256;
    d[bam + 0xA2] = b'A';
    d[bam + 0xA3] = b'B';
    d
}

fn run_until(d: &mut Drive, addr: u16, max: u32) -> u32 {
    for c in 0..max {
        d.tick(false, false, false);
        if d.peek(addr) == 1 { return c; }
    }
    panic!("marker ${addr:04x} not set after {max} cycles, pc={:04x}", d.cpu().pc);
}

#[test]
fn read_header_via_so() {
    let mut a = Asm::new(0xC000);
    init(&mut a);
    a.l("sync").abs(BIT_A, 0x1C00).br(BMI, "sync");
    a.b(&[CLV]).imm(LDY_I, 0);
    a.l("rd").br(BVC, "rd").b(&[CLV]).abs(LDA_A, 0x1C01).abs(STA_AY, 0x0300).b(&[INY]).imm(CPY_I, 10).br(BNE, "rd");
    a.abs(LDA_A, 0x0300).imm(CMP_I, 0x52).br(BNE, "sync");
    a.imm(LDA_I, 1).abs(STA_A, 0x0310);
    a.l("done").jmp("done");
    let rom = build_rom(&a.finish(), &[], None);

    let mut d = Drive::new();
    assert!(d.set_rom(&rom));
    d.insert(&make_d64()).unwrap();
    d.reset();
    let cycles = run_until(&mut d, 0x0310, 600_000);
    assert!(cycles < 50_000, "{cycles}");
    assert!(d.motor() && d.led());
    assert_eq!(d.half_track(), 36);
    let hdr = gcr_decode(&d.ram()[0x300..0x30A]).expect("valid GCR");
    assert_eq!(hdr[0], 0x08);
    assert_eq!(hdr[3], 18);
    assert!(hdr[2] < 19);
    assert_eq!(hdr[1], hdr[2] ^ hdr[3] ^ hdr[4] ^ hdr[5]);
    assert_eq!((hdr[5], hdr[4]), (b'A', b'B'));
    assert_eq!(&hdr[6..8], &[0x0F, 0x0F]);
    assert!(!d.dirty());
}

#[test]
fn write_sector_and_read_back() {
    let sector = 5u8;
    let new: Vec<u8> = (0..256).map(|i| (255 - i) as u8 ^ 0x3C).collect();
    let mut blk = vec![0x07];
    blk.extend_from_slice(&new);
    blk.push(new.iter().fold(0, |a, &x| a ^ x));
    blk.extend([0, 0]);
    let gblk = gcr_encode(&blk);
    assert_eq!(gblk.len(), 325);
    let hdr = gcr_encode(&[0x08, sector ^ 18 ^ b'B' ^ b'A', sector, 18, b'B', b'A', 0x0F, 0x0F]);

    let mut a = Asm::new(0xC000);
    init(&mut a);
    // find the header
    a.l("find").abs(BIT_A, 0x1C00).br(BMI, "find").b(&[CLV]).imm(LDX_I, 0);
    a.l("h1").br(BVC, "h1").b(&[CLV]).abs(LDA_A, 0x1C01).abs(CMP_AX, 0xD200).br(BNE, "find")
        .b(&[INX]).imm(CPX_I, 10).br(BNE, "h1");
    // skip 8 gap bytes
    a.imm(LDX_I, 8);
    a.l("g").br(BVC, "g").b(&[CLV, DEX]).br(BNE, "g");
    // write mode: PA output $FF, CB2 low
    a.imm(LDA_I, 0xFF).abs(STA_A, 0x1C01).abs(STA_A, 0x1C03);
    a.imm(LDA_I, 0xCE).abs(STA_A, 0x1C0C);
    a.imm(LDX_I, 5);
    a.l("w1").br(BVC, "w1").b(&[CLV, DEX]).br(BNE, "w1");
    a.imm(LDY_I, 0);
    a.l("w2").abs(LDA_AY, 0xD000).l("w2w").br(BVC, "w2w").b(&[CLV]).abs(STA_A, 0x1C01).b(&[INY]).br(BNE, "w2");
    a.l("w3").abs(LDA_AY, 0xD100).l("w3w").br(BVC, "w3w").b(&[CLV]).abs(STA_A, 0x1C01).b(&[INY]).imm(CPY_I, 69).br(BNE, "w3");
    a.l("wl").br(BVC, "wl").b(&[CLV]);
    a.l("wl2").br(BVC, "wl2").b(&[CLV]);
    // back to read mode
    a.imm(LDA_I, 0xEE).abs(STA_A, 0x1C0C).imm(LDA_I, 0).abs(STA_A, 0x1C03);
    a.imm(LDA_I, 1).abs(STA_A, 0x0311);
    // read back: header, then data block
    a.l("f2").abs(BIT_A, 0x1C00).br(BMI, "f2").b(&[CLV]).imm(LDX_I, 0);
    a.l("h2").br(BVC, "h2").b(&[CLV]).abs(LDA_A, 0x1C01).abs(CMP_AX, 0xD200).br(BNE, "f2")
        .b(&[INX]).imm(CPX_I, 10).br(BNE, "h2");
    a.l("s3").abs(BIT_A, 0x1C00).br(BMI, "s3").b(&[CLV]).imm(LDY_I, 0);
    a.l("r1").br(BVC, "r1").b(&[CLV]).abs(LDA_A, 0x1C01).abs(STA_AY, 0x0400).b(&[INY]).br(BNE, "r1");
    a.l("r2").br(BVC, "r2").b(&[CLV]).abs(LDA_A, 0x1C01).abs(STA_AY, 0x0500).b(&[INY]).imm(CPY_I, 69).br(BNE, "r2");
    a.imm(LDA_I, 1).abs(STA_A, 0x0310);
    a.l("done").jmp("done");
    let rom = build_rom(&a.finish(), &[(0xD000, &gblk), (0xD200, &hdr)], None);

    let orig = make_d64();
    let mut d = Drive::new();
    d.set_rom(&rom);
    d.insert(&orig).unwrap();
    // the write-protect sensor is covered while the disk is being inserted
    for _ in 0..c64_drive::drive::WPS_SWAP_CYCLES { d.tick(false, false, false); }
    d.ram_mut().fill(0);
    d.reset();
    run_until(&mut d, 0x0311, 600_000);
    assert!(d.dirty());
    run_until(&mut d, 0x0310, 600_000);
    assert_eq!(&d.ram()[0x400..0x400 + 325], &gblk[..]);
    let back = gcr_decode(&d.ram()[0x400..0x400 + 325]).unwrap();
    assert_eq!(&back[1..257], &new[..]);

    // Exported image: exactly this sector changed.
    let out = d.export_d64().expect("all sectors readable");
    let off = ((1..18).map(|t| sectors_per_track(t) as usize).sum::<usize>() + sector as usize) * 256;
    let mut want = orig.clone();
    want[off..off + 256].copy_from_slice(&new);
    assert_eq!(out.len(), want.len());
    assert!(out == want);
    // G64 export reloads to the same content
    let g = d.export_g64().unwrap();
    let mut d2 = Drive::new();
    d2.insert(&g).unwrap();
    assert!(d2.export_d64().unwrap() == want);
    assert!(!d2.dirty());
}

#[test]
fn write_protect_prevents_writing() {
    // Same idea, simplified: switch to write mode for a while with protection on.
    let mut a = Asm::new(0xC000);
    init(&mut a);
    a.imm(LDA_I, 0x00).abs(STA_A, 0x1C01).imm(LDA_I, 0xFF).abs(STA_A, 0x1C03);
    a.imm(LDA_I, 0xCE).abs(STA_A, 0x1C0C);
    a.l("loop").jmp("loop");
    let rom = build_rom(&a.finish(), &[], None);
    let mut d = Drive::new();
    d.set_rom(&rom);
    d.insert(&make_d64()).unwrap();
    d.set_write_protect(true);
    for _ in 0..300_000 { d.tick(false, false, false); }
    assert_eq!(d.peek(0x1C00) & 0x10, 0);
    assert!(!d.dirty());
    assert!(d.export_d64().unwrap() == make_d64());
    d.set_write_protect(false);
    for _ in 0..300_000 { d.tick(false, false, false); }
    assert_ne!(d.peek(0x1C00) & 0x10, 0);
    assert!(d.dirty());
    assert!(d.export_d64().is_none()); // track 18 wiped with zero bytes
}

#[test]
fn wps_changes_on_disk_swap() {
    let mut a = Asm::new(0xC000);
    a.l("loop").jmp("loop");
    let rom = build_rom(&a.finish(), &[], None);
    let mut d = Drive::new();
    d.set_rom(&rom);
    for _ in 0..10 { d.tick(false, false, false); }
    assert_ne!(d.peek(0x1C00) & 0x10, 0); // no disk: light passes
    d.insert(&make_d64()).unwrap();
    d.tick(false, false, false);
    assert_eq!(d.peek(0x1C00) & 0x10, 0); // covered while inserting
    for _ in 0..c64_drive::drive::WPS_SWAP_CYCLES { d.tick(false, false, false); }
    assert_ne!(d.peek(0x1C00) & 0x10, 0);
    d.eject();
    d.tick(false, false, false);
    assert_eq!(d.peek(0x1C00) & 0x10, 0);
    assert!(!d.has_disk());
}

#[test]
fn stepper_moves_head() {
    let mut a = Asm::new(0xC000);
    init(&mut a);
    // Each phase is held ~2600 cycles (two LDX #0/DEX/BNE loops), longer than the head needs.
    const WAIT: [u8; 10] = [0xA2, 0x00, 0xCA, 0xD0, 0xFD, 0xA2, 0x00, 0xCA, 0xD0, 0xFD];
    // up 4 half tracks: phases 3,0,1,2 (head starts on coil 2)
    for v in [0x4F, 0x4C, 0x4D, 0x4E] { a.imm(LDA_I, v).abs(STA_A, 0x1C00).b(&WAIT); }
    a.imm(LDA_I, 1).abs(STA_A, 0x0310);
    // down 6: 1,0,3,2,1,0
    for v in [0x4D, 0x4C, 0x4F, 0x4E, 0x4D, 0x4C] { a.imm(LDA_I, v).abs(STA_A, 0x1C00).b(&WAIT); }
    a.imm(LDA_I, 1).abs(STA_A, 0x0311);
    // motor off (bit 2 clear): phase changes are ignored
    for v in [0x48, 0x49, 0x4A, 0x4B, 0x48] { a.imm(LDA_I, v).abs(STA_A, 0x1C00).b(&WAIT); }
    a.imm(LDA_I, 1).abs(STA_A, 0x0312);
    a.l("loop").jmp("loop");
    let rom = build_rom(&a.finish(), &[], None);
    let mut d = Drive::new();
    d.set_rom(&rom);
    assert_eq!(d.half_track(), 36);
    run_until(&mut d, 0x0310, 20_000);
    assert_eq!(d.half_track(), 40);
    run_until(&mut d, 0x0311, 30_000);
    assert_eq!(d.half_track(), 34);
    run_until(&mut d, 0x0312, 30_000);
    assert_eq!(d.half_track(), 34);
    assert!(!d.motor());
}

#[test]
fn iec_atn_acknowledge() {
    let mut a = Asm::new(0xC000);
    a.b(&[SEI, CLD]).imm(LDX_I, 0xFF).b(&[TXS]);
    a.imm(LDA_I, 0x00).abs(STA_A, 0x1800);
    a.imm(LDA_I, 0x1A).abs(STA_A, 0x1802);
    a.imm(LDA_I, 0x01).abs(STA_A, 0x180C); // CA1 positive edge (ATN asserted)
    a.imm(LDA_I, 0x82).abs(STA_A, 0x180E);
    a.b(&[CLI]);
    a.l("loop").abs(LDA_A, 0x1800).abs(STA_A, 0x0300).jmp("loop");
    let irq = a.pc();
    a.abs(INC_A, 0x0320).abs(LDA_A, 0x1801).imm(LDA_I, 0x10).abs(STA_A, 0x1800).b(&[RTI]);
    let rom = build_rom(&a.finish(), &[], Some(irq));

    let mut d = Drive::new();
    assert!(!d.clk_out() && !d.data_out()); // no ROM: silent
    d.tick(true, false, false);
    assert!(!d.data_out());
    d.set_rom(&rom);
    d.reset();
    for _ in 0..200 { d.tick(false, false, false); }
    assert!(!d.clk_out() && !d.data_out());
    let pb = d.ram()[0x300];
    assert_eq!(pb & 0x85, 0); // no ATN, CLK, DATA
    assert_eq!(pb & 0x60, 0); // device 8 jumpers
    for _ in 0..50 { d.tick(false, true, false); }
    assert_eq!(d.ram()[0x300] & 0x05, 0x04);
    for _ in 0..50 { d.tick(false, false, true); }
    assert_eq!(d.ram()[0x300] & 0x05, 0x01);
    // ATN asserted: hardware pulls DATA at once, before the CPU reacts
    d.tick(true, false, false);
    assert!(d.data_out());
    assert_eq!(d.ram()[0x320], 0);
    for _ in 0..100 { d.tick(true, false, false); }
    assert_eq!(d.ram()[0x320], 1);
    assert!(!d.data_out()); // ATNA set by the handler releases DATA
    assert_ne!(d.ram()[0x300] & 0x80, 0);
    // ATN released while ATNA still set: XOR pulls DATA again; no new interrupt (wrong edge)
    for _ in 0..100 { d.tick(false, false, false); }
    assert!(d.data_out());
    assert_eq!(d.ram()[0x320], 1);
    assert_eq!(c64_drive::drive::iec_outputs(0x0A, false), (true, true));
    assert_eq!(c64_drive::drive::iec_outputs(0x00, true), (false, true));
    assert_eq!(c64_drive::drive::iec_outputs(0x10, true), (false, false));
}

#[test]
fn memory_map_mirrors() {
    let mut a = Asm::new(0xC000);
    a.imm(LDA_I, 0x5A).abs(STA_A, 0x0123).imm(LDA_I, 0x77).abs(STA_A, 0x6245).imm(LDA_I, 0x3F).abs(STA_A, 0x1F83);
    a.imm(LDA_I, 1).abs(STA_A, 0x0310);
    a.l("loop").jmp("loop");
    let rom = build_rom(&a.finish(), &[], None);
    let mut d = Drive::new();
    d.set_rom(&rom);
    run_until(&mut d, 0x0310, 1000);
    assert_eq!(d.peek(0x2123), 0x5A); // RAM mirror (A13); $0800-$17FF is open bus
    assert_eq!(d.peek(0x0245), 0x77);
    assert_eq!(d.peek(0x1C03), 0x3F); // VIA2 DDRA via mirror $1F83
    assert_eq!(d.peek(0x8000), d.peek(0xC000));
    assert_eq!(d.peek(0xBFFD), 0xC0);
    assert!(!d.set_rom(&[0; 100]));
}

fn snap(d: &mut Drive) -> Vec<u8> {
    let mut v = vec![];
    d.snap(&mut Snapper::save(&mut v));
    v
}

#[test]
fn snapshot_determinism() {
    // Reader ROM looping forever over the disk; plus noise from an unformatted half track.
    let mut a = Asm::new(0xC000);
    init(&mut a);
    a.imm(LDA_I, 0x4F).abs(STA_A, 0x1C00); // step to half track 37 (unformatted, noise)
    a.imm(LDY_I, 0);
    a.l("rd").br(BVC, "rd").b(&[CLV]).abs(LDA_A, 0x1C01).abs(STA_AY, 0x0400).b(&[INY]).jmp("rd");
    let rom = build_rom(&a.finish(), &[], None);
    for disk in [true, false] {
        let mut d = Drive::new();
        d.set_rom(&rom);
        if disk { d.insert(&make_d64()).unwrap(); }
        for _ in 0..123_457 { d.tick(false, false, false); }
        let s = snap(&mut d);
        for i in 0..200_000u32 { d.tick(i % 7000 < 30, false, false); }
        let end1 = snap(&mut d);

        let mut d2 = Drive::new();
        d2.set_rom(&rom);
        let mut l = Snapper::load(&s);
        d2.snap(&mut l);
        assert_eq!(l.finish(), Ok(()));
        assert_eq!(snap(&mut d2), s);
        for i in 0..200_000u32 { d2.tick(i % 7000 < 30, false, false); }
        assert!(snap(&mut d2) == end1);
        assert_eq!(d2.half_track(), 37);
        // bytes were read
        assert!(d2.ram()[0x400..0x500].iter().any(|&b| b != 0));
        // truncated snapshot fails cleanly
        let mut d3 = Drive::new();
        let mut l = Snapper::load(&s[..s.len() / 2]);
        d3.snap(&mut l);
        assert!(l.finish().is_err());
    }
}
