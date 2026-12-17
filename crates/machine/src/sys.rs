//! Alles, was am Bus haengt: RAM, ROMs, Chips, Modul, Tastatur.
use crate::cart::Cart;
use c64_cia::Cia;
use c64_common::{Bus, Snap, SnapError, Snapper, VicMem};
use c64_sid::{Sid, SidModel};
use c64_vic::Vic;

/// So lange halten die unbeschalteten Portbits 6/7 ihre Ladung (rund 350 ms).
const PORT_FADE: u64 = 350_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Area {
    Ram,
    Basic,
    Kernal,
    Char,
    Io,
    RomL,
    RomH,
    Open,
}

pub struct Sys {
    pub ram: Box<[u8; 0x10000]>,
    color: [u8; 0x400],
    pub(crate) basic: Box<[u8; 0x2000]>,
    pub(crate) kernal: Box<[u8; 0x2000]>,
    pub(crate) chargen: Box<[u8; 0x1000]>,
    pub vic: Vic,
    pub cia1: Cia,
    pub cia2: Cia,
    pub sid: Sid,
    pub(crate) cart: Option<Cart>,
    pub(crate) cart_file: Vec<u8>,
    ddr: u8,
    port: u8,
    /// Zuletzt getriebener Wert der Bits 6/7 und Zyklus, in dem er verfaellt.
    float: u8,
    float_until: [u64; 2],
    map: [Area; 16],
    ultimax: bool,
    vic_bank: u16,
    keys: [u8; 8],
    joy: [u8; 2],
    pa1: u8,
    pb1: u8,
    pub(crate) restore: u8,
    /// Die CPU ist per RDY angehalten: ihr wiederholter Lesezugriff hat keine Wirkung.
    pub(crate) stalled: bool,
    pub cycles: u64,
    /// Letzter Schreibzugriff auf $D7FF: Ergebnisregister der VICE-Testprogramme.
    pub test_exit: Option<u8>,
    pub(crate) iec_clk: bool,
    pub(crate) iec_data: bool,
}

struct VicView<'a> {
    ram: &'a [u8; 0x10000],
    chargen: &'a [u8; 0x1000],
    color: &'a [u8; 0x400],
    cart: Option<&'a Cart>,
    bank: u16,
    ultimax: bool,
}

impl VicMem for VicView<'_> {
    #[inline]
    fn vic_read(&mut self, addr: u16) -> u8 {
        let a = addr & 0x3fff;
        if self.ultimax {
            if a >= 0x3000 {
                return self.cart.and_then(|c| c.read_hi(a | 0x1000)).unwrap_or(0xff);
            }
        } else if a & 0x3000 == 0x1000 && self.bank & 0x4000 == 0 {
            return self.chargen[(a & 0xfff) as usize];
        }
        self.ram[(self.bank | a) as usize]
    }
    #[inline]
    fn color_read(&mut self, addr: u16) -> u8 {
        self.color[(addr & 0x3ff) as usize]
    }
}

impl Sys {
    pub(crate) fn new(sample_rate: f64) -> Self {
        Sys {
            ram: Box::new([0; 0x10000]),
            color: [0; 0x400],
            basic: Box::new([0xff; 0x2000]),
            kernal: Box::new([0xff; 0x2000]),
            chargen: Box::new([0; 0x1000]),
            vic: Vic::new(),
            cia1: Cia::new(),
            cia2: Cia::new(),
            sid: Sid::new(SidModel::Mos6581, sample_rate),
            cart: None,
            cart_file: vec![],
            ddr: 0,
            port: 0,
            float: 0,
            float_until: [0; 2],
            map: [Area::Ram; 16],
            ultimax: false,
            vic_bank: 0,
            keys: [0; 8],
            joy: [0; 2],
            pa1: 0xff,
            pb1: 0xff,
            restore: 0,
            stalled: false,
            cycles: 0,
            test_exit: None,
            iec_clk: false,
            iec_data: false,
        }
    }

    pub(crate) fn reset(&mut self) {
        // Typisches Einschaltmuster der RAM-Chips.
        for (i, b) in self.ram.iter_mut().enumerate() {
            *b = if i & 0x40 == 0 { 0 } else { 0xff };
        }
        self.ddr = 0;
        self.port = 0;
        self.float = 0;
        self.float_until = [0; 2];
        self.test_exit = None;
        self.restore = 0;
        self.vic.reset();
        self.cia1.reset();
        self.cia2.reset();
        self.cia1.set_tod_hz(50);
        self.cia2.set_tod_hz(50);
        self.sid.reset();
        self.sid.clear_samples();
        if let Some(c) = self.cart.as_mut() {
            c.reset()
        }
        self.update_bank();
        self.remap();
        self.scan_keys();
    }

    #[inline]
    pub(crate) fn tick_chips(&mut self) {
        let mut view = VicView {
            ram: &self.ram,
            chargen: &self.chargen,
            color: &self.color,
            cart: self.cart.as_ref(),
            bank: self.vic_bank,
            ultimax: self.ultimax,
        };
        self.vic.tick(&mut view);
        self.cia1.tick();
        self.cia2.tick();
    }

    fn update_bank(&mut self) {
        self.vic_bank = (!self.cia2.pa_out() as u16 & 3) << 14;
    }

    fn port_pins(&self) -> u8 {
        // Bits 0-2 und 4 haben Pull-ups (4: keine Datasette-Taste gedrueckt). Bit 3 haelt seinen Pegel,
        // 6/7 nur kurz; Bit 5 zieht der Motortreiber auf Low.
        let mut f = 0x17 | self.float & 8;
        if self.cycles < self.float_until[0] {
            f |= self.float & 0x40
        }
        if self.cycles < self.float_until[1] {
            f |= self.float & 0x80
        }
        (self.port & self.ddr) | (f & !self.ddr)
    }

    fn write_port(&mut self, a: u16, v: u8) {
        let (od, op) = (self.ddr, self.port);
        if a == 0 {
            self.ddr = v
        } else {
            self.port = v
        }
        if od & 8 != 0 {
            self.float = (self.float & !8) | (op & 8);
        }
        for (i, bit) in [0x40u8, 0x80].into_iter().enumerate() {
            if od & bit != 0 && self.ddr & bit == 0 {
                self.float = (self.float & !bit) | (op & bit);
                self.float_until[i] = self.cycles + PORT_FADE;
            }
        }
        self.remap();
    }

    /// PLA: Aufteilung in 4K-Bloecken.
    fn remap(&mut self) {
        use Area::*;
        let p = self.port | !self.ddr;
        let (lo, hi, ch) = (p & 1 != 0, p & 2 != 0, p & 4 != 0);
        let (exrom, game) = self.cart.as_ref().map_or((true, true), |c| (c.st.exrom, c.st.game));
        let mut m = [Ram; 16];
        self.ultimax = exrom && !game;
        if self.ultimax {
            m = [Ram, Open, Open, Open, Open, Open, Open, Open, RomL, RomL, Open, Open, Open, Io, RomH, RomH];
        } else {
            let c16 = !exrom && !game;
            if !exrom && lo && hi {
                m[8] = RomL;
                m[9] = RomL;
            }
            let a = if c16 && hi {
                RomH
            } else if !c16 && lo && hi {
                Basic
            } else {
                Ram
            };
            m[0xa] = a;
            m[0xb] = a;
            m[0xd] = if !(lo || hi) {
                Ram
            } else if ch {
                Io
            } else if c16 && !hi {
                Ram
            } else {
                Char
            };
            if hi {
                m[0xe] = Kernal;
                m[0xf] = Kernal;
            }
        }
        self.map = m;
    }

    pub(crate) fn key(&mut self, row: u8, col: u8, down: bool) {
        if row > 7 || col > 7 {
            return;
        }
        let k = &mut self.keys[row as usize];
        if down {
            *k |= 1 << col
        } else {
            *k &= !(1 << col)
        }
        self.scan_keys();
    }

    pub(crate) fn joystick(&mut self, port: u8, bits: u8) {
        if let 1 | 2 = port {
            self.joy[port as usize - 1] = bits & 0x1f;
            self.scan_keys();
        }
    }

    /// Pegel an CIA1 aus Tastenmatrix und Joysticks; Tasten leiten in beide Richtungen.
    fn scan_keys(&mut self) {
        let mut pa = self.cia1.pa_out() & !self.joy[1];
        let mut pb = self.cia1.pb_out() & !self.joy[0];
        if self.keys != [0; 8] {
            loop {
                let old = (pa, pb);
                for (r, &k) in self.keys.iter().enumerate() {
                    if pa & (1 << r) == 0 {
                        pb &= !k
                    }
                    if !pb & k != 0 {
                        pa &= !(1 << r)
                    }
                }
                if old == (pa, pb) {
                    break;
                }
            }
        }
        self.pa1 = pa;
        self.pb1 = pb;
        self.vic.set_lightpen(pb & 0x10 == 0);
    }

    fn pa2(&self) -> u8 {
        0x3f | (!self.iec_clk as u8) << 6 | (!self.iec_data as u8) << 7
    }

    fn io_read(&mut self, a: u16) -> u8 {
        let r = (a & 0xf) as u8;
        match a >> 8 & 0xf {
            0..=3 => self.vic.read((a & 0x3f) as u8),
            4..=7 => self.sid.read((a & 0x1f) as u8),
            8..=0xb => self.color[(a & 0x3ff) as usize] & 0xf | self.vic.last_phi1() & 0xf0,
            0xc => self.cia1.read(r, self.pa1, self.pb1),
            0xd => {
                let pa = self.pa2();
                self.cia2.read(r, pa, 0xff)
            }
            _ => self.cart.as_mut().and_then(|c| c.read_io(a)).unwrap_or_else(|| self.vic.last_phi1()),
        }
    }

    fn io_write(&mut self, a: u16, v: u8) {
        let r = (a & 0xf) as u8;
        match a >> 8 & 0xf {
            0..=3 => self.vic.write((a & 0x3f) as u8, v),
            4..=7 => {
                if a == 0xd7ff {
                    self.test_exit = Some(v)
                }
                self.sid.write((a & 0x1f) as u8, v)
            }
            8..=0xb => self.color[(a & 0x3ff) as usize] = v & 0xf,
            0xc => {
                self.cia1.write(r, v);
                // Ports, DDRs and CRA/CRB (PB6/PB7 timer output on or off) change the pin levels.
                if r < 4 || r >= 14 {
                    self.scan_keys()
                }
            }
            0xd => {
                self.cia2.write(r, v);
                self.update_bank();
            }
            _ => {
                if self.cart.as_mut().is_some_and(|c| c.write_io(a, v)) {
                    self.remap()
                }
            }
        }
    }

    /// CPU-Sicht ohne Seiteneffekte.
    pub fn peek(&self, a: u16) -> u8 {
        if a < 2 {
            return if a == 0 { self.ddr } else { self.port_pins() };
        }
        match self.map[(a >> 12) as usize] {
            Area::Ram => self.ram[a as usize],
            Area::Basic => self.basic[(a & 0x1fff) as usize],
            Area::Kernal => self.kernal[(a & 0x1fff) as usize],
            Area::Char => self.chargen[(a & 0xfff) as usize],
            Area::RomL => self.cart.as_ref().and_then(|c| c.read_lo(a)).unwrap_or(0xff),
            Area::RomH => self.cart.as_ref().and_then(|c| c.read_hi(a)).unwrap_or(0xff),
            Area::Open => self.vic.last_phi1(),
            Area::Io => match a >> 8 & 0xf {
                0..=3 => self.vic.peek((a & 0x3f) as u8),
                4..=7 => self.sid.peek((a & 0x1f) as u8),
                8..=0xb => self.color[(a & 0x3ff) as usize] & 0xf | 0xf0,
                0xc => self.cia1.peek((a & 0xf) as u8, self.pa1, self.pb1),
                0xd => self.cia2.peek((a & 0xf) as u8, self.pa2(), 0xff),
                _ => self.cart.as_ref().and_then(|c| c.peek_io(a)).unwrap_or(0xff),
            },
        }
    }

    pub(crate) fn after_load(&mut self) {
        self.remap();
        self.update_bank();
        self.scan_keys();
    }
}

impl Snap for Sys {
    fn snap(&mut self, s: &mut Snapper) {
        s.bytes(&mut self.ram[..]);
        s.bytes(&mut self.color);
        self.vic.snap(s);
        self.cia1.snap(s);
        self.cia2.snap(s);
        self.sid.snap(s);
        self.cart_file.snap(s);
        if s.is_loading() {
            if s.error().is_some() {
                return;
            }
            self.cart = if self.cart_file.is_empty() { None } else { Cart::parse(&self.cart_file) };
            if self.cart.is_none() && !self.cart_file.is_empty() {
                s.fail(SnapError::BadData);
                return;
            }
        }
        if let Some(c) = self.cart.as_mut() {
            c.st.snap(s);
            if c.st.ram.len() != 256 {
                c.reset();
                s.fail(SnapError::BadData);
                return;
            }
        }
        self.ddr.snap(s);
        self.port.snap(s);
        self.float.snap(s);
        self.float_until.snap(s);
        self.restore.snap(s);
        self.cycles.snap(s);
        self.iec_clk.snap(s);
        self.iec_data.snap(s);
    }
}

impl Bus for Sys {
    #[inline]
    fn read(&mut self, a: u16) -> u8 {
        if self.stalled {
            return self.vic.last_phi1();
        }
        match self.map[(a >> 12) as usize] {
            Area::Ram if a > 1 => self.ram[a as usize],
            Area::Kernal => self.kernal[(a & 0x1fff) as usize],
            Area::Basic => self.basic[(a & 0x1fff) as usize],
            Area::Io => self.io_read(a),
            _ => self.peek(a),
        }
    }
    #[inline]
    fn write(&mut self, a: u16, v: u8) {
        if a < 2 {
            // Der interne Port treibt den Datenbus nicht: im RAM landet das VIC-Byte.
            self.ram[a as usize] = self.vic.last_phi1();
            self.write_port(a, v);
            return;
        }
        match self.map[(a >> 12) as usize] {
            Area::Io => self.io_write(a, v),
            Area::Open => {}
            Area::RomL | Area::RomH if self.ultimax => {}
            _ => self.ram[a as usize] = v,
        }
    }
}

/// Schreibzugriff des Debuggers, wirkt wie ein CPU-Schreibzugriff.
pub fn poke(s: &mut Sys, a: u16, v: u8) {
    s.write(a, v)
}
