//! The 1541 board: CPU, 2K RAM, ROM, VIA1 (IEC) and VIA2 (disk controller).

use crate::disk::{self, DiskError};
use crate::head::Head;
use crate::via::Via;
use c64_common::{Bus, Snap, Snapper};
use c64_cpu::Cpu;

/// Cycles during which the write-protect sensor is covered while a disk is inserted or removed.
pub const WPS_SWAP_CYCLES: u32 = 400_000;
/// Time the head needs for one half track step after the stepper coils change (inertia).
/// Faster coil changes than this let the rotor fall back (drive/inertia: 4 half steps in ~2 ms
/// do not move a real head); the DOS steps every ~15 ms, loaders at a few ms.
pub const STEP_CYCLES: u16 = 1500;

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
    bus: u8,
    /// Head movement in progress: cycles left and direction (+1/-1, 0 = resting).
    step_timer: u16,
    step_dir: i8,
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
        self.bus.snap(s);
        self.step_timer.snap(s);
        let mut dir = self.step_dir as u8;
        dir.snap(s);
        self.step_dir = dir as i8;
        if s.is_loading() { self.phase &= 3; self.zone &= 3; }
    }
}

struct DriveBus<'a> {
    ram: &'a mut [u8; 2048],
    rom: &'a [u8],
    via1: &'a mut Via,
    via2: &'a mut Via,
    /// Last value on the data bus; unmapped addresses read it back (open bus).
    bus: &'a mut u8,
}

/// Address decoding of the 1541 board: ROM with A15, RAM when A11 = A12 = 0 (mirrored by A13/A14),
/// VIA1 at $1800 and VIA2 at $1C00 (mirrored likewise). Everything else is not driven (openbus tests).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Area { Rom, Ram, Via1, Via2, Open }

#[inline]
pub fn decode(addr: u16) -> Area {
    if addr & 0x8000 != 0 { return Area::Rom; }
    match addr & 0x1C00 {
        0x0000 | 0x0400 => Area::Ram,
        0x1800 => Area::Via1,
        0x1C00 => Area::Via2,
        _ => Area::Open,
    }
}

impl Bus for DriveBus<'_> {
    #[inline]
    fn read(&mut self, addr: u16) -> u8 {
        let v = match decode(addr) {
            Area::Rom => self.rom.get((addr & 0x3FFF) as usize).copied().unwrap_or(0),
            Area::Ram => self.ram[(addr & 0x7FF) as usize],
            Area::Via1 => self.via1.read(addr as u8 & 15),
            Area::Via2 => self.via2.read(addr as u8 & 15),
            Area::Open => *self.bus,
        };
        *self.bus = v;
        v
    }
    #[inline]
    fn write(&mut self, addr: u16, val: u8) {
        *self.bus = val;
        match decode(addr) {
            Area::Ram => self.ram[(addr & 0x7FF) as usize] = val,
            Area::Via1 => self.via1.write(addr as u8 & 15, val),
            Area::Via2 => self.via2.write(addr as u8 & 15, val),
            Area::Rom | Area::Open => {}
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
            bus: 0,
            step_timer: 0,
            step_dir: 0,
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
            self.stepper();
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
        let mut bus = DriveBus { ram: &mut self.ram, rom: &self.rom, via1: &mut self.via1, via2: &mut self.via2, bus: &mut self.bus };
        self.cpu.tick(&mut bus, true);
        self.update_outputs();
    }

    /// Applies VIA2 port B / CB2 outputs to the mechanics.
    fn update_outputs(&mut self) {
        let pb = self.via2.pb_out();
        self.motor = pb & 0x04 != 0;
        self.led = pb & 0x08 != 0;
        self.zone = (pb >> 5) & 3;
        self.phase = pb & 3;
        self.head.set_write_mode(!self.via2.cb2_out());
    }

    /// Stepper motor (coils powered with the spindle motor): the head is pulled one half track
    /// towards the energised coil, which takes STEP_CYCLES. Coil phase 2 away from the head pulls
    /// both ways; a moving head keeps its direction then, a resting one stays (as VICE).
    /// A direction change restarts the movement, so quickly cycling coils leave the head in place.
    fn stepper(&mut self) {
        let pos = self.head.half_track.wrapping_sub(2) & 3;
        let dir = match self.phase.wrapping_sub(pos) & 3 {
            0 => { self.step_timer = 0; self.step_dir = 0; return; }
            1 => 1,
            3 => -1,
            _ => self.step_dir,
        };
        if dir == 0 { return; }
        if dir != self.step_dir || self.step_timer == 0 {
            self.step_dir = dir;
            self.step_timer = STEP_CYCLES;
        }
        self.step_timer -= 1;
        if self.step_timer == 0 {
            let before = self.head.half_track;
            self.head.step(dir > 0);
            // At the end stop the head cannot follow: rest there.
            if self.head.half_track == before { self.step_dir = 0; } else { self.step_timer = 0; }
        }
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
        match decode(addr) {
            Area::Rom => self.rom.get((addr & 0x3FFF) as usize).copied().unwrap_or(0),
            Area::Ram => self.ram[(addr & 0x7FF) as usize],
            Area::Via1 => self.via1.peek(addr as u8 & 15),
            Area::Via2 => self.via2.peek(addr as u8 & 15),
            Area::Open => self.bus,
        }
    }

    /// Direct RAM access (debugger / tests).
    pub fn ram(&self) -> &[u8; 2048] { &self.ram }
    pub fn ram_mut(&mut self) -> &mut [u8; 2048] { &mut self.ram }
    pub fn via1(&self) -> &Via { &self.via1 }
    pub fn via2(&self) -> &Via { &self.via2 }
    pub fn head(&self) -> &Head { &self.head }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drive with a ROM that runs `code` from $C000.
    pub(crate) fn drive_with(code: &[u8]) -> Drive {
        let mut rom = vec![0xEA; 0x4000];
        rom[..code.len()].copy_from_slice(code);
        rom[0x3FFC..0x3FFE].copy_from_slice(&[0x00, 0xC0]);
        let mut d = Drive::new();
        assert!(d.set_rom(&rom));
        d.reset();
        d
    }

    #[test]
    fn open_bus_and_mirrors() {
        let mut d = drive_with(&[
            0xA2, 0x01, 0xBD, 0xFF, 0x07, 0x85, 0x10, // LDX #1, LDA $07FF,X (dummy read $0700), STA $10
            0xAD, 0x23, 0x48, 0x85, 0x11, // LDA $4823 (open): last bus value = $48
            0xA9, 0x77, 0x8D, 0x05, 0x60, // STA $6005: RAM mirror
            0x8D, 0x05, 0x08, // STA $0805: open, ignored
            0x4C, 0x16, 0xC0,
        ]);
        d.ram_mut()[0x700] = 0x5A;
        d.ram_mut()[0x005] = 0x00;
        for _ in 0..100 { d.tick(false, false, false); }
        assert_eq!(d.ram()[0x10], 0x5A);
        assert_eq!(d.ram()[0x11], 0x48);
        assert_eq!(d.ram()[0x05], 0x77);
        assert_eq!(d.peek(0x2005), 0x77);
        assert_eq!(decode(0x3800), Area::Via1);
        assert_eq!(decode(0x7C0F), Area::Via2);
        assert_eq!(decode(0x1000), Area::Open);
    }

    /// ROM loop that copies RAM $00 to VIA2 port B (motor, stepper phase).
    fn stepper_drive() -> Drive {
        let mut d = drive_with(&[0xA9, 0x0F, 0x8D, 0x02, 0x1C, 0xA5, 0x00, 0x8D, 0x00, 0x1C, 0x4C, 0x05, 0xC0]);
        d.ram_mut()[0] = 0x06; // motor on, coil 2 = head position on track 18
        for _ in 0..3000 { d.tick(false, false, false); }
        assert_eq!(d.half_track(), 36);
        d
    }

    #[test]
    fn stepper_moves_after_a_delay() {
        let mut d = stepper_drive();
        d.ram_mut()[0] = 0x07;
        for _ in 0..STEP_CYCLES - 20 { d.tick(false, false, false); }
        assert_eq!(d.half_track(), 36);
        for _ in 0..40 { d.tick(false, false, false); }
        assert_eq!(d.half_track(), 37);
        // Two half steps in a row (full track) work.
        d.ram_mut()[0] = 0x04;
        for _ in 0..400 { d.tick(false, false, false); }
        d.ram_mut()[0] = 0x05;
        for _ in 0..2 * STEP_CYCLES as u32 { d.tick(false, false, false); }
        assert_eq!(d.half_track(), 39);
    }

    #[test]
    fn stepper_inertia_fast_cycle_keeps_head() {
        // drive/inertia: four half steps 256..512 cycles apart end on the original coil.
        let mut d = stepper_drive();
        for ph in [1u8, 0, 3, 2] {
            d.ram_mut()[0] = 0x04 | ph;
            for _ in 0..500 { d.tick(false, false, false); }
        }
        for _ in 0..5000 { d.tick(false, false, false); }
        assert_eq!(d.half_track(), 36);
        // Motor off: no coil power, no movement.
        d.ram_mut()[0] = 0x03;
        for _ in 0..5000 { d.tick(false, false, false); }
        assert_eq!(d.half_track(), 36);
    }
}
