//! Steckmodule: Banking und Leitungen EXROM/GAME.
use c64_common::impl_snap;

/// CRT-Hardwaretypen, die unterstuetzt werden.
const GENERIC: u16 = 0;
const OCEAN: u16 = 5;
const SYSTEM3: u16 = 15;
const DINAMIC: u16 = 17;
const MAGIC_DESK: u16 = 19;
const EASYFLASH: u16 = 32;

type Bank = [u8; 0x2000];

pub struct Cart {
    hw: u16,
    base_exrom: bool,
    base_game: bool,
    lo: Vec<Bank>,
    hi: Vec<Bank>,
    pub st: CartState,
}

#[derive(Clone, Default)]
pub struct CartState {
    pub exrom: bool,
    pub game: bool,
    bank: usize,
    ctl: u8,
    pub ram: Vec<u8>,
}
impl_snap!(CartState { exrom, game, bank, ctl, ram });

fn put(v: &mut Vec<Bank>, bank: usize, off: usize, d: &[u8]) {
    while v.len() <= bank {
        v.push([0xff; 0x2000]);
    }
    if off == 0 && d.len() < 0x2000 && d.len().is_power_of_two() {
        // Kleinere ROMs spiegeln sich im 8K-Fenster.
        for (i, b) in v[bank].iter_mut().enumerate() {
            *b = d[i % d.len()];
        }
    } else {
        let n = d.len().min(0x2000 - off);
        v[bank][off..off + n].copy_from_slice(&d[..n]);
    }
}

impl Cart {
    /// `None` bei kaputter Datei oder nicht unterstuetztem Typ.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let crt = c64_media::parse_crt(data)?;
        if ![GENERIC, OCEAN, SYSTEM3, DINAMIC, MAGIC_DESK, EASYFLASH].contains(&crt.hw) {
            return None;
        }
        let (mut lo, mut hi): (Vec<Bank>, Vec<Bank>) = (vec![], vec![]);
        for c in &crt.chips {
            if !c.rom || c.data.is_empty() {
                continue;
            }
            let bank = c.bank as usize;
            if bank >= 128 {
                return None;
            }
            let off = (c.addr & 0x1fff) as usize;
            match c.addr {
                0x8000..=0x9fff => {
                    put(&mut lo, bank, off, &c.data[..c.data.len().min(0x2000 - off)]);
                    if off == 0 && c.data.len() > 0x2000 {
                        put(&mut hi, bank, 0, &c.data[0x2000..]);
                    }
                }
                0xa000..=0xbfff | 0xe000..=0xffff => {
                    // Ocean blendet jede Bank in beide Fenster ein.
                    if crt.hw == OCEAN {
                        put(&mut lo, bank, off, &c.data);
                    }
                    put(&mut hi, bank, off, &c.data)
                }
                _ => return None,
            }
        }
        if lo.is_empty() && hi.is_empty() {
            return None;
        }
        if crt.hw == OCEAN && hi.is_empty() {
            hi = lo.clone();
        }
        let (base_exrom, base_game) = match crt.hw {
            SYSTEM3 | DINAMIC | MAGIC_DESK => (false, true),
            EASYFLASH => (true, false),
            _ => (crt.exrom, crt.game),
        };
        let mut c = Cart { hw: crt.hw, base_exrom, base_game, lo, hi, st: CartState::default() };
        c.reset();
        Some(c)
    }

    pub fn reset(&mut self) {
        self.st = CartState { exrom: self.base_exrom, game: self.base_game, bank: 0, ctl: 0, ram: vec![0; 256] };
    }

    #[inline]
    pub fn read_lo(&self, a: u16) -> Option<u8> {
        self.lo.get(self.st.bank).map(|b| b[(a & 0x1fff) as usize])
    }

    #[inline]
    pub fn read_hi(&self, a: u16) -> Option<u8> {
        self.hi.get(self.st.bank).map(|b| b[(a & 0x1fff) as usize])
    }

    pub fn peek_io(&self, a: u16) -> Option<u8> {
        (self.hw == EASYFLASH && a >= 0xdf00).then(|| self.st.ram[(a & 0xff) as usize])
    }

    /// Lesezugriff auf $DE00-$DFFF.
    pub fn read_io(&mut self, a: u16) -> Option<u8> {
        match self.hw {
            DINAMIC if a < 0xdf00 => self.st.bank = (a & 0x0f) as usize,
            SYSTEM3 if a < 0xdf00 => self.st.bank = 0,
            _ => {}
        }
        self.peek_io(a)
    }

    /// `true`: Speicheraufteilung neu berechnen.
    pub fn write_io(&mut self, a: u16, v: u8) -> bool {
        match self.hw {
            OCEAN if a < 0xdf00 => self.st.bank = (v & 0x3f) as usize,
            SYSTEM3 if a < 0xdf00 => self.st.bank = (a & 0x3f) as usize,
            MAGIC_DESK if a < 0xdf00 => {
                self.st.bank = (v & 0x7f) as usize;
                self.st.exrom = v & 0x80 != 0;
                return true;
            }
            EASYFLASH if a >= 0xdf00 => self.st.ram[(a & 0xff) as usize] = v,
            EASYFLASH if a & 2 == 0 => self.st.bank = (v & 0x3f) as usize,
            EASYFLASH => {
                self.st.ctl = v;
                self.st.exrom = v & 2 == 0;
                // Ohne Bit 2 bestimmt der Boot-Schalter GAME (Stellung "Boot" = low).
                self.st.game = v & 4 != 0 && v & 1 == 0;
                return true;
            }
            _ => {}
        }
        false
    }
}
