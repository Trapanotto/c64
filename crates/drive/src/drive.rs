//! The 1541 board: CPU, 2K RAM, ROM, VIA1 (IEC) and VIA2 (disk controller).

use crate::disk::{self, DiskError};
use crate::head::Head;
use crate::via::Via;
use c64_common::{Bus, Snap, Snapper};
use c64_cpu::Cpu;

/// Cycles during which the write-protect sensor is covered while a disk is inserted or removed.
pub const WPS_SWAP_CYCLES: u32 = 400_000;

pub struct Drive {
    cpu: Cpu,
    ram: [u8; 2048],
    rom: Vec<u8>,
    via1: Via,
    via2: Via,
    head: Head,
    atn: bool,
    so: bool,
    phase: u8,
    motor: bool,
    led: bool,
    zone: u8,
    write_protect: bool,
    wps_swap: u32,
}

impl Default for Drive { fn default() -> Self { Self::new() } }

impl Snap for Drive {
    fn snap(&mut self, s: &mut Snapper) {
        self.cpu.snap(s);
        self.ram.snap(s);
        self.via1.snap(s);
        self.via2.snap(s);
        self.head.snap(s);
        self.atn.snap(s);
        self.so.snap(s);
        self.phase.snap(s);
        self.motor.snap(s);
        self.led.snap(s);
        self.zone.snap(s);
        self.write_protect.snap(s);
        self.wps_swap.snap(s);
        if s.is_loading() { self.phase &= 3; self.zone &= 3; }
    }
}

struct DriveBus<'a> {
    ram: &'a mut [u8; 2048],
    rom: &'a [u8],
    via1: &'a mut Via,
    via2: &'a mut Via,
}

impl Bus for DriveBus<'_> {
    #[inline]
    fn read(&mut self, addr: u16) -> u8 {
        if addr & 0x8000 != 0 { return self.rom.get((addr & 0x3FFF) as usize).copied().unwrap_or(0); }
        match addr & 0x1C00 {
            0x1800 => self.via1.read(addr as u8 & 15),
            0x1C00 => self.via2.read(addr as u8 & 15),
            _ => self.ram[(addr & 0x7FF) as usize],
        }
    }
    #[inline]
    fn write(&mut self, addr: u16, val: u8) {
        if addr & 0x8000 != 0 { return; }
        match addr & 0x1C00 {
            0x1800 => self.via1.write(addr as u8 & 15, val),
            0x1C00 => self.via2.write(addr as u8 & 15, val),
            _ => self.ram[(addr & 0x7FF) as usize] = val,
        }
    }
}

/// IEC outputs from VIA1 port B (pin levels) and the ATN line: (clk pulled, data pulled).
/// DATA is also pulled by the ATN acknowledge logic when ATN (inverted, PB7 side) XOR ATNA (PB4) is true.
pub fn iec_outputs(pb: u8, atn: bool) -> (bool, bool) {
    let clk = pb & 0x08 != 0;
    let atna = pb & 0x10 != 0;
    let data = pb & 0x02 != 0 || (atn != atna);
    (clk, data)
}

impl Drive {
    pub fn new() -> Self {
        let mut d = Drive {
            cpu: Cpu::new(),
            ram: [0; 2048],
            rom: Vec::new(),
            via1: Via::new(),
            via2: Via::new(),
            head: Head::new(),
            atn: false,
            so: false,
            phase: 3,
            motor: false,
            led: false,
            zone: 3,
            write_protect: false,
            wps_swap: 0,
        };
        d.reset();
        d
    }

    /// Reset line: CPU and both VIAs. Disk, head position and RAM are kept.
    pub fn reset(&mut self) {
        // Bring the edge inputs to their current levels before RES clears the flags.
        self.via1.set_ca1(self.atn);
        self.via2.set_ca1(true);
        self.cpu.reset();
        self.via1.reset();
        self.via2.reset();
        self.head.set_write_mode(false);
        self.head.byte_ready = false;
        self.so = false;
        self.update_outputs();
    }

    pub fn set_rom(&mut self, rom: &[u8]) -> bool {
        if rom.len() != 16384 { return false; }
        self.rom = rom.to_vec();
        true
    }
    pub fn has_rom(&self) -> bool { !self.rom.is_empty() }

    pub fn insert(&mut self, data: &[u8]) -> Result<(), DiskError> {
        let d = disk::load_image(data)?;
        self.head.set_disk(Some(d));
        self.wps_swap = WPS_SWAP_CYCLES;
        Ok(())
    }
    pub fn eject(&mut self) {
        if self.head.disk.is_some() { self.wps_swap = WPS_SWAP_CYCLES; }
        self.head.set_disk(None);
    }
    pub fn has_disk(&self) -> bool { self.head.disk.is_some() }
    pub fn set_write_protect(&mut self, on: bool) { self.write_protect = on; }
    pub fn export_d64(&self) -> Option<Vec<u8>> { disk::disk_to_d64(self.head.disk.as_ref()?) }
    pub fn export_g64(&self) -> Option<Vec<u8>> { Some(disk::disk_to_g64(self.head.disk.as_ref()?)) }
    /// Disk content was modified by writing since insert.
    pub fn dirty(&self) -> bool { self.head.dirty }

    /// Write-protect sense input level (PB4): low = protected or light barrier covered.
    fn wps(&self) -> bool { !(self.wps_swap > 0 || (self.write_protect && self.head.disk.is_some())) }

    /// One 1 MHz cycle. Line arguments: true = pulled low by anybody on the bus.
    pub fn tick(&mut self, atn: bool, clk: bool, data: bool) {
        if self.rom.is_empty() { return; }
        self.atn = atn;

        // VIA1: IEC inputs through the inverters; device number 8 (PB5/PB6 jumpers low).
        let (c_out, d_out) = iec_outputs(self.via1.pb_out(), atn);
        let clk_l = clk || c_out;
        let data_l = data || d_out;
        self.via1.pb_in = (data_l as u8) | ((clk_l as u8) << 2) | ((atn as u8) << 7) | 0x1A;
        self.via1.set_ca1(atn);

        // Disk electronics.
        if self.motor {
            let protect = !self.wps();
            self.head.cycle(self.zone, self.via2.pa_out(), protect);
        }
        if self.wps_swap > 0 { self.wps_swap -= 1; }
        let soe = self.via2.ca2_out();
        let ready = self.head.byte_ready && soe;
        self.via2.pa_in = self.head.rsr as u8;
        self.via2.pb_in = 0x6F | ((self.wps() as u8) << 4) | ((!self.head.sync() as u8) << 7);
        self.via2.set_ca1(!ready);
        if ready && !self.so { self.cpu.set_so(); }
        self.so = ready;

        self.via1.tick();
        self.via2.tick();
        self.cpu.set_irq(self.via1.irq() || self.via2.irq());
        let mut bus = DriveBus { ram: &mut self.ram, rom: &self.rom, via1: &mut self.via1, via2: &mut self.via2 };
        self.cpu.tick(&mut bus, true);
        self.update_outputs();
    }

    /// Applies VIA2 port B / CB2 outputs to the mechanics.
    fn update_outputs(&mut self) {
        let pb = self.via2.pb_out();
        self.motor = pb & 0x04 != 0;
        self.led = pb & 0x08 != 0;
        self.zone = (pb >> 5) & 3;
        let ph = pb & 3;
        if ph != self.phase {
            if self.motor {
                match ph.wrapping_sub(self.phase) & 3 {
                    1 => self.head.step(true),
                    3 => self.head.step(false),
                    _ => {}
                }
            }
            self.phase = ph;
        }
        self.head.set_write_mode(!self.via2.cb2_out());
    }

    pub fn clk_out(&self) -> bool { !self.rom.is_empty() && iec_outputs(self.via1.pb_out(), self.atn).0 }
    pub fn data_out(&self) -> bool { !self.rom.is_empty() && iec_outputs(self.via1.pb_out(), self.atn).1 }
    pub fn led(&self) -> bool { self.led }
    pub fn motor(&self) -> bool { self.motor }
    /// Head position in half tracks: 2 = track 1, 36 = track 18, 37 = track 18.5 (range 2..=85).
    pub fn half_track(&self) -> u8 { self.head.half_track }
    pub fn cpu(&self) -> &Cpu { &self.cpu }

    /// Memory read without side effects.
    pub fn peek(&self, addr: u16) -> u8 {
        if addr & 0x8000 != 0 { return self.rom.get((addr & 0x3FFF) as usize).copied().unwrap_or(0); }
        match addr & 0x1C00 {
            0x1800 => self.via1.peek(addr as u8 & 15),
            0x1C00 => self.via2.peek(addr as u8 & 15),
            _ => self.ram[(addr & 0x7FF) as usize],
        }
    }

    /// Direct RAM access (debugger / tests).
    pub fn ram(&self) -> &[u8; 2048] { &self.ram }
    pub fn ram_mut(&mut self) -> &mut [u8; 2048] { &mut self.ram }
    pub fn via1(&self) -> &Via { &self.via1 }
    pub fn via2(&self) -> &Via { &self.via2 }
    pub fn head(&self) -> &Head { &self.head }
}
