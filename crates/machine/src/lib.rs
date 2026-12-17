//! Verdrahtung des C64: PLA, Prozessorport, Tastatur, IEC-Bus, Module, Spielstaende.
mod cart;
mod sys;

use c64_common::{Snap, SnapError, Snapper};
use c64_cpu::Cpu;
use c64_drive::{DiskError, Drive};
use cart::Cart;

pub use c64_cpu::disassemble;
pub use c64_media as media;
pub use c64_sid::SidModel;
pub use c64_vic::{FB_H, FB_W};
pub use sys::{poke, Sys};

pub const CLOCK_HZ: u32 = 985_248;
const DRIVE_HZ: u32 = 1_000_000;
pub const SNAP_MAGIC: u32 = 0x4e53_3436; // "64SN"
const SNAP_VERSION: u16 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RomKind {
    Basic,
    Kernal,
    Char,
    Drive,
}

pub struct C64 {
    pub cpu: Cpu,
    pub sys: Sys,
    pub drive: Drive,
    drive_on: bool,
    drive_acc: u32,
    sample_rate: f64,
    bps: Vec<u16>,
    /// Beim Fortsetzen von einem Haltepunkt diesen einmal ueberspringen.
    skip_bp: bool,
}

impl C64 {
    pub fn new(sample_rate: f64) -> Self {
        let mut c = C64 {
            cpu: Cpu::new(),
            sys: Sys::new(sample_rate),
            drive: Drive::new(),
            drive_on: true,
            drive_acc: 0,
            sample_rate,
            bps: vec![],
            skip_bp: false,
        };
        c.reset();
        c
    }

    pub fn reset(&mut self) {
        self.sys.reset();
        self.cpu = Cpu::new();
        self.cpu.reset();
        self.drive.reset();
        self.skip_bp = false;
        self.update_iec();
    }

    pub fn set_rom(&mut self, kind: RomKind, d: &[u8]) -> bool {
        fn cp(to: &mut [u8], d: &[u8]) -> bool {
            let ok = to.len() == d.len();
            if ok {
                to.copy_from_slice(d)
            }
            ok
        }
        match kind {
            RomKind::Basic => cp(&mut self.sys.basic[..], d),
            RomKind::Kernal => cp(&mut self.sys.kernal[..], d),
            RomKind::Char => cp(&mut self.sys.chargen[..], d),
            RomKind::Drive => self.drive.set_rom(d),
        }
    }

    fn drive_active(&self) -> bool {
        self.drive_on && self.drive.has_rom()
    }
    pub fn set_drive_enabled(&mut self, on: bool) {
        self.drive_on = on;
        self.update_iec();
    }
    pub fn drive_enabled(&self) -> bool {
        self.drive_on
    }

    /// Open-Collector-Bus: low, sobald ein Teilnehmer zieht. Liefert ATN.
    #[inline]
    fn update_iec(&mut self) -> bool {
        let pa = self.sys.cia2.pa_out();
        self.update_iec_from(pa)
    }
    #[inline]
    fn update_iec_from(&mut self, pa: u8) -> bool {
        let on = self.drive_active();
        self.sys.iec_clk = pa & 0x10 != 0 || on && self.drive.clk_out();
        self.sys.iec_data = pa & 0x20 != 0 || on && self.drive.data_out();
        pa & 8 != 0
    }

    pub fn nmi_line(&self) -> bool {
        self.sys.cia2.irq() || self.sys.restore > 0
    }
    pub fn irq_line(&self) -> bool {
        self.sys.vic.irq() || self.sys.cia1.irq()
    }

    /// Ein Takt, Reihenfolge laut docs/ARCHITECTURE.md.
    #[inline]
    pub fn cycle(&mut self) {
        self.sys.tick_chips();
        self.cpu.set_irq(self.sys.vic.irq() || self.sys.cia1.irq());
        self.cpu.set_nmi(self.sys.cia2.irq() || self.sys.restore > 0);
        if self.sys.restore > 0 {
            self.sys.restore -= 1
        }
        let ba = self.sys.vic.ba();
        self.sys.stalled = !ba;
        let pa_before = self.sys.cia2.pa_out();
        self.cpu.tick(&mut self.sys, ba);
        self.sys.sid.tick();
        self.sys.cycles += 1;
        let mut atn = self.update_iec_from(pa_before);
        self.drive_acc += DRIVE_HZ;
        while self.drive_acc >= CLOCK_HZ {
            self.drive_acc -= CLOCK_HZ;
            if self.drive_active() {
                self.drive.tick(atn, self.sys.iec_clk, self.sys.iec_data);
                atn = self.update_iec_from(pa_before);
            }
        }
        self.update_iec();
    }

    #[inline]
    fn at_bp(&mut self) -> bool {
        if self.bps.is_empty() || !self.cpu.at_instruction_start() {
            return false;
        }
        if std::mem::take(&mut self.skip_bp) {
            return false;
        }
        self.skip_bp = self.bps.contains(&self.cpu.pc);
        self.skip_bp
    }

    /// `true`: Bild fertig, `false`: Haltepunkt erreicht.
    pub fn run_frame(&mut self) -> bool {
        loop {
            if self.at_bp() {
                return false;
            }
            self.cycle();
            if self.sys.vic.take_frame() {
                return true;
            }
        }
    }

    pub fn run_cycles(&mut self, n: u32) -> u32 {
        for i in 0..n {
            if self.at_bp() {
                return i;
            }
            self.cycle();
        }
        n
    }

    /// Eine Instruktion; bei blockierter CPU hoechstens einige Rasterzeilen.
    pub fn step(&mut self) {
        let mut started = false;
        for _ in 0..200 {
            self.cycle();
            let boundary = self.cpu.at_instruction_start();
            started |= !boundary;
            if started && boundary {
                break;
            }
        }
        self.skip_bp = true;
    }

    pub fn bp_add(&mut self, a: u16) {
        if !self.bps.contains(&a) {
            self.bps.push(a)
        }
    }
    pub fn bp_remove(&mut self, a: u16) {
        self.bps.retain(|&x| x != a)
    }
    pub fn bp_clear(&mut self) {
        self.bps.clear();
        self.skip_bp = false;
    }

    pub fn key(&mut self, row: u8, col: u8, down: bool) {
        self.sys.key(row, col, down)
    }
    pub fn restore_key(&mut self, down: bool) {
        if down {
            self.sys.restore = 20
        }
    }
    pub fn joystick(&mut self, port: u8, bits: u8) {
        self.sys.joystick(port, bits)
    }
    pub fn set_sample_rate(&mut self, hz: f64) {
        self.sample_rate = hz;
        self.sys.sid.set_sample_rate(hz);
    }
    pub fn insert_disk(&mut self, d: &[u8]) -> Result<(), DiskError> {
        self.drive.insert(d)
    }

    pub fn insert_cart(&mut self, d: &[u8]) -> bool {
        let Some(c) = Cart::parse(d) else { return false };
        self.sys.cart = Some(c);
        self.sys.cart_file = d.to_vec();
        self.reset();
        true
    }
    pub fn eject_cart(&mut self) {
        self.sys.cart = None;
        self.sys.cart_file.clear();
        self.reset();
    }
    pub fn has_cart(&self) -> bool {
        self.sys.cart.is_some()
    }

    /// BASIC wartet auf Eingabe: "READY." steht in Bildschirmcodes da, Cursor blinkt.
    fn ready(&self) -> bool {
        const READY: [u8; 6] = [18, 5, 1, 4, 25, 46];
        let r = &self.sys.ram;
        r[0x400..0x7e8].windows(6).any(|w| w == READY) && r[0xc6] == 0 && r[0xcc] == 0
    }

    /// Setzt zurueck, wartet auf BASIC, legt das Programm (mit Ladeadresse) in den Speicher und startet es.
    pub fn run_prg(&mut self, prg: &[u8]) -> bool {
        if prg.len() < 3 {
            return false;
        }
        self.sys.cart = None;
        self.sys.cart_file.clear();
        let bps = std::mem::take(&mut self.bps);
        self.reset();
        let ok = (0..300).any(|_| {
            self.run_frame();
            self.ready()
        });
        self.sys.sid.clear_samples();
        self.bps = bps;
        if !ok {
            return false;
        }
        let load = u16::from_le_bytes([prg[0], prg[1]]) as usize;
        let body = &prg[2..];
        let n = body.len().min(0x10000 - load);
        let ram = &mut self.sys.ram;
        ram[load..load + n].copy_from_slice(&body[..n]);
        let [l, h] = ((load + n).min(0xffff) as u16).to_le_bytes();
        let cmd = if load == 0x0801 {
            for a in [0x2d, 0x2f, 0x31, 0xae] {
                ram[a] = l;
                ram[a + 1] = h;
            }
            "RUN\r".to_string()
        } else {
            format!("SYS{load}\r")
        };
        ram[0x277..0x277 + cmd.len()].copy_from_slice(cmd.as_bytes());
        ram[0xc6] = cmd.len() as u8;
        true
    }

    fn snap_all(&mut self, s: &mut Snapper) {
        let (mut m, mut v) = (SNAP_MAGIC, SNAP_VERSION);
        m.snap(s);
        v.snap(s);
        if m != SNAP_MAGIC || v != SNAP_VERSION {
            s.fail(SnapError::BadData);
            return;
        }
        self.cpu.snap(s);
        self.drive.snap(s);
        self.drive_on.snap(s);
        self.drive_acc.snap(s);
        self.sys.snap(s);
    }

    pub fn save_state(&mut self) -> Vec<u8> {
        let mut v = Vec::with_capacity(700_000);
        self.snap_all(&mut Snapper::save(&mut v));
        v
    }

    /// Bei Fehlern bleibt der bisherige Zustand erhalten.
    pub fn load_state(&mut self, d: &[u8]) -> Result<(), SnapError> {
        let old = self.save_state();
        let mut s = Snapper::load(d);
        self.snap_all(&mut s);
        let r = s.finish();
        if r.is_err() {
            self.snap_all(&mut Snapper::load(&old));
        }
        self.drive_acc %= CLOCK_HZ;
        self.sys.sid.set_sample_rate(self.sample_rate);
        self.sys.after_load();
        self.skip_bp = false;
        r
    }
}
