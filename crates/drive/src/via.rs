//! MOS 6522 VIA.
//!
//! Timing convention: `tick()` runs at the start of each 1 MHz cycle, before any CPU register access in
//! that cycle. A write to T1CH in cycle C makes the counter read N in C+1, 0 in C+1+N and $FFFF in C+2+N,
//! where the interrupt flag becomes visible; in free-run mode the latch is reloaded in C+3+N (period N+2).

use c64_common::impl_snap;

pub const IFR_CA2: u8 = 0x01;
pub const IFR_CA1: u8 = 0x02;
pub const IFR_SR: u8 = 0x04;
pub const IFR_CB2: u8 = 0x08;
pub const IFR_CB1: u8 = 0x10;
pub const IFR_T2: u8 = 0x20;
pub const IFR_T1: u8 = 0x40;

#[derive(Clone, Debug, PartialEq)]
pub struct Via {
    /// External levels on port A/B pins (1 = high). Set by the owner.
    pub pa_in: u8,
    pub pb_in: u8,
    ora: u8,
    orb: u8,
    ddra: u8,
    ddrb: u8,
    t1c: u16,
    t1l: u16,
    t2c: u16,
    t2l: u8,
    t2_new: u16,
    t1_load: bool,
    t2_load: bool,
    t1_armed: bool,
    t2_armed: bool,
    pb7: bool,
    acr: u8,
    pcr: u8,
    ifr: u8,
    ier: u8,
    sr: u8,
    sr_bits: u8,
    sr_active: bool,
    sr_clk: bool,
    sr_out: bool,
    ira: u8,
    irb: u8,
    ca1: bool,
    ca2: bool,
    cb1: bool,
    cb2: bool,
    ca2_out: bool,
    cb2_out: bool,
    ca2_pulse: u8,
    cb2_pulse: u8,
    pb6: bool,
    t2_reload8: bool,
}

impl_snap!(Via {
    pa_in, pb_in, ora, orb, ddra, ddrb, t1c, t1l, t2c, t2l, t2_new, t1_load, t2_load, t1_armed, t2_armed,
    pb7, acr, pcr, ifr, ier, sr, sr_bits, sr_active, sr_clk, sr_out, ira, irb, ca1, ca2, cb1, cb2,
    ca2_out, cb2_out, ca2_pulse, cb2_pulse, pb6, t2_reload8
});

impl Default for Via { fn default() -> Self { Self::new() } }

impl Via {
    pub fn new() -> Self {
        Via {
            pa_in: 0xFF, pb_in: 0xFF, ora: 0, orb: 0, ddra: 0, ddrb: 0,
            t1c: 0xFFFF, t1l: 0xFFFF, t2c: 0xFFFF, t2l: 0xFF, t2_new: 0, t1_load: false, t2_load: false,
            t1_armed: false, t2_armed: false, pb7: true, acr: 0, pcr: 0, ifr: 0, ier: 0,
            sr: 0, sr_bits: 0, sr_active: false, sr_clk: true, sr_out: true, ira: 0, irb: 0,
            ca1: true, ca2: true, cb1: true, cb2: true, ca2_out: true, cb2_out: true,
            ca2_pulse: 0, cb2_pulse: 0, pb6: true, t2_reload8: false,
        }
    }

    /// RES: clears registers except timers, latches and shift register.
    pub fn reset(&mut self) {
        self.ora = 0; self.orb = 0; self.ddra = 0; self.ddrb = 0;
        self.acr = 0; self.pcr = 0; self.ifr = 0; self.ier = 0;
        self.t1_armed = false; self.t2_armed = false; self.pb7 = true;
        self.sr_active = false; self.sr_bits = 0; self.sr_clk = true; self.sr_out = true;
        self.ca2_out = true; self.cb2_out = true; self.ca2_pulse = 0; self.cb2_pulse = 0;
    }

    pub fn irq(&self) -> bool { self.ifr & self.ier & 0x7F != 0 }

    fn ca2_mode(&self) -> u8 { (self.pcr >> 1) & 7 }
    fn cb2_mode(&self) -> u8 { (self.pcr >> 5) & 7 }
    fn sr_mode(&self) -> u8 { (self.acr >> 2) & 7 }

    /// Port A output levels: ORA where output, high (floating) where input.
    pub fn pa_out(&self) -> u8 { self.ora | !self.ddra }
    /// Port B output levels incl. PB7 timer output when enabled.
    pub fn pb_out(&self) -> u8 {
        let v = self.orb | !self.ddrb;
        if self.acr & 0x80 != 0 { (v & 0x7F) | ((self.pb7 as u8) << 7) } else { v }
    }
    /// CA2 level (true = high).
    pub fn ca2_out(&self) -> bool {
        match self.ca2_mode() { 0..=3 => self.ca2, 4 | 5 => self.ca2_out, 6 => false, _ => true }
    }
    /// CB2 level (true = high).
    pub fn cb2_out(&self) -> bool {
        if self.sr_mode() >= 4 { return self.sr_out; }
        match self.cb2_mode() { 0..=3 => self.cb2, 4 | 5 => self.cb2_out, 6 => false, _ => true }
    }

    fn pa_pins(&self) -> u8 { (self.ora | !self.ddra) & self.pa_in }

    pub fn tick(&mut self) {
        // Pulse outputs: low for one full cycle after the access.
        if self.ca2_pulse > 0 { self.ca2_pulse -= 1; } else if self.ca2_mode() == 5 { self.ca2_out = true; }
        if self.cb2_pulse > 0 { self.cb2_pulse -= 1; } else if self.cb2_mode() == 5 { self.cb2_out = true; }

        // Timer 1
        if self.t1_load {
            self.t1_load = false;
            self.t1c = self.t1l;
        } else if self.t1c == 0 {
            self.t1c = 0xFFFF;
            // Only a write to T1CH arms the interrupt; in free-run mode it stays armed, a one-shot
            // underflow disarms it even if free-run is selected later (VICE viacore, via3a).
            if self.t1_armed {
                self.ifr |= IFR_T1;
                self.pb7 = !self.pb7;
                if self.acr & 0x40 == 0 { self.t1_armed = false; }
            }
            self.t1_load = true;
        } else {
            self.t1c -= 1;
        }

        // Timer 2
        let srm = self.sr_mode();
        if self.t2_load {
            self.t2_load = false;
            self.t2c = self.t2_new;
        } else if self.acr & 0x20 != 0 {
            let pb6 = self.pb_in & 0x40 != 0;
            if self.pb6 && !pb6 {
                self.t2c = self.t2c.wrapping_sub(1);
                if self.t2c == 0 && self.t2_armed { self.ifr |= IFR_T2; self.t2_armed = false; }
            }
            self.pb6 = pb6;
        } else if self.t2_reload8 {
            // 8 bit mode: the cycle after the low byte showed $FF it is reloaded from the latch.
            self.t2_reload8 = false;
            self.t2c = (self.t2c & 0xFF00) | self.t2l as u16;
            if srm == 1 || srm == 4 || srm == 5 { self.sr_clock(); }
        } else if srm == 1 || srm == 4 || srm == 5 {
            // Shift register clocked by T2: the low byte counts N..0, $FF, then reloads (period N+2).
            // Each low underflow still decrements the high byte; 0000 -> FFFF raises the (one) T2
            // interrupt as in 16 bit mode (VICE viacore t2_zero/underflow alarms, via20).
            let lo = self.t2c as u8;
            if lo == 0 {
                let hi = ((self.t2c >> 8) as u8).wrapping_sub(1);
                if hi == 0xFF && self.t2_armed { self.ifr |= IFR_T2; self.t2_armed = false; }
                self.t2c = (hi as u16) << 8 | 0xFF;
                self.t2_reload8 = true;
            } else {
                self.t2c -= 1;
            }
        } else {
            if self.t2c == 0 && self.t2_armed { self.ifr |= IFR_T2; self.t2_armed = false; }
            self.t2c = self.t2c.wrapping_sub(1);
        }
        if self.acr & 0x20 == 0 { self.pb6 = self.pb_in & 0x40 != 0; }

        // Shift register under phi2
        if srm == 2 || srm == 6 { self.sr_clock(); }
    }

    /// One half period of the shift clock; shifting happens on the rising edge.
    fn sr_clock(&mut self) {
        self.sr_clk = !self.sr_clk;
        if self.sr_clk { self.sr_shift(); }
    }

    fn sr_shift(&mut self) {
        let m = self.sr_mode();
        if m == 0 || (!self.sr_active && m != 4) { return; }
        if m < 4 {
            self.sr = (self.sr << 1) | self.cb2 as u8;
        } else {
            let b = self.sr >> 7;
            self.sr = (self.sr << 1) | b;
            self.sr_out = b != 0;
        }
        self.sr_bits = self.sr_bits.wrapping_add(1);
        if self.sr_bits >= 8 {
            self.sr_bits = 0;
            if m != 4 { self.ifr |= IFR_SR; self.sr_active = false; }
        }
    }

    fn sr_start(&mut self) {
        self.ifr &= !IFR_SR;
        self.sr_bits = 0;
        self.sr_active = true;
    }

    pub fn set_ca1(&mut self, high: bool) {
        if high == self.ca1 { return; }
        self.ca1 = high;
        if high == (self.pcr & 1 != 0) {
            self.ifr |= IFR_CA1;
            if self.acr & 1 != 0 { self.ira = self.pa_pins(); }
            if self.ca2_mode() == 4 { self.ca2_out = true; }
        }
    }
    pub fn set_ca2(&mut self, high: bool) {
        if high == self.ca2 { return; }
        self.ca2 = high;
        if self.pcr & 0x08 == 0 && high == (self.pcr & 0x04 != 0) { self.ifr |= IFR_CA2; }
    }
    pub fn set_cb1(&mut self, high: bool) {
        if high == self.cb1 { return; }
        self.cb1 = high;
        if high == (self.pcr & 0x10 != 0) {
            self.ifr |= IFR_CB1;
            if self.acr & 2 != 0 { self.irb = self.pb_in; }
            if self.cb2_mode() == 4 { self.cb2_out = true; }
        }
        let m = self.sr_mode();
        if (m == 3 || m == 7) && high { self.sr_shift(); }
    }
    pub fn set_cb2(&mut self, high: bool) {
        if high == self.cb2 { return; }
        self.cb2 = high;
        if self.pcr & 0x80 == 0 && high == (self.pcr & 0x40 != 0) { self.ifr |= IFR_CB2; }
    }

    fn read_irb(&self) -> u8 {
        let pins = if self.acr & 2 != 0 { self.irb } else { self.pb_in };
        let v = (self.orb & self.ddrb) | (pins & !self.ddrb);
        if self.acr & 0x80 != 0 { (v & 0x7F) | ((self.pb7 as u8) << 7) } else { v }
    }
    fn read_ira(&self) -> u8 { if self.acr & 1 != 0 { self.ira } else { self.pa_pins() } }

    /// Register read without side effects.
    pub fn peek(&self, reg: u8) -> u8 {
        match reg & 15 {
            0 => self.read_irb(),
            1 | 15 => self.read_ira(),
            2 => self.ddrb,
            3 => self.ddra,
            4 => self.t1c as u8,
            5 => (self.t1c >> 8) as u8,
            6 => self.t1l as u8,
            7 => (self.t1l >> 8) as u8,
            8 => self.t2c as u8,
            9 => (self.t2c >> 8) as u8,
            10 => self.sr,
            11 => self.acr,
            12 => self.pcr,
            13 => self.ifr | if self.irq() { 0x80 } else { 0 },
            _ => self.ier | 0x80,
        }
    }

    fn clear_ca(&mut self) {
        let m = self.ca2_mode();
        self.ifr &= !IFR_CA1;
        if m != 1 && m != 3 { self.ifr &= !IFR_CA2; }
    }
    fn clear_cb(&mut self) {
        let m = self.cb2_mode();
        self.ifr &= !IFR_CB1;
        if m != 1 && m != 3 { self.ifr &= !IFR_CB2; }
    }
    fn ca2_handshake(&mut self) {
        match self.ca2_mode() { 4 => self.ca2_out = false, 5 => { self.ca2_out = false; self.ca2_pulse = 1; } _ => {} }
    }

    pub fn read(&mut self, reg: u8) -> u8 {
        let v = self.peek(reg);
        match reg & 15 {
            0 => self.clear_cb(),
            1 => { self.clear_ca(); self.ca2_handshake(); }
            4 => self.ifr &= !IFR_T1,
            8 => self.ifr &= !IFR_T2,
            10 => self.sr_start(),
            _ => {}
        }
        v
    }

    pub fn write(&mut self, reg: u8, v: u8) {
        match reg & 15 {
            0 => {
                self.orb = v;
                self.clear_cb();
                match self.cb2_mode() { 4 => self.cb2_out = false, 5 => { self.cb2_out = false; self.cb2_pulse = 1; } _ => {} }
            }
            1 => { self.ora = v; self.clear_ca(); self.ca2_handshake(); }
            2 => self.ddrb = v,
            3 => self.ddra = v,
            4 | 6 => self.t1l = (self.t1l & 0xFF00) | v as u16,
            5 => {
                self.t1l = (self.t1l & 0x00FF) | (v as u16) << 8;
                self.t1_load = true;
                self.ifr &= !IFR_T1;
                self.t1_armed = true;
                self.pb7 = false;
            }
            7 => { self.t1l = (self.t1l & 0x00FF) | (v as u16) << 8; self.ifr &= !IFR_T1; }
            8 => self.t2l = v,
            9 => {
                self.t2_new = self.t2l as u16 | (v as u16) << 8;
                self.t2_load = true;
                self.t2_reload8 = false;
                self.ifr &= !IFR_T2;
                self.t2_armed = true;
            }
            10 => { self.sr = v; self.sr_start(); }
            11 => {
                // Switching T2 between clock and PB6 counting takes effect one cycle late: the counter
                // holds for a cycle when started and decrements once more when stopped (VICE viacore).
                if (self.acr ^ v) & 0x20 != 0 && !self.t2_load {
                    self.t2_new = if v & 0x20 != 0 { self.t2c.wrapping_sub(1) } else { self.t2c };
                    self.t2_load = true;
                }
                if (self.acr ^ v) & v & 0x80 != 0 { self.pb7 = true; }
                self.acr = v;
            }
            12 => { self.pcr = v; self.ca2_out = true; self.cb2_out = true; }
            13 => self.ifr &= !(v & 0x7F),
            14 => if v & 0x80 != 0 { self.ier |= v & 0x7F } else { self.ier &= !(v & 0x7F) },
            _ => self.ora = v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t1_one_shot_timing() {
        let mut v = Via::new();
        v.write(14, 0x80 | IFR_T1);
        v.write(4, 5);
        v.write(5, 0); // cycle 0
        let mut seen = vec![];
        for c in 1..=10 {
            v.tick();
            seen.push(v.peek(4) as u16 | (v.peek(5) as u16) << 8);
            let f = v.peek(13) & IFR_T1 != 0;
            assert_eq!(f, c >= 7, "cycle {c}");
            assert_eq!(v.irq(), c >= 7);
        }
        assert_eq!(seen, vec![5, 4, 3, 2, 1, 0, 0xFFFF, 5, 4, 3]);
        // read T1CL clears the flag; one-shot: no second interrupt
        v.read(4);
        for _ in 0..20 { v.tick(); assert!(!v.irq()); }
    }

    #[test]
    fn t1_free_run_period_and_pb7() {
        let mut v = Via::new();
        v.write(11, 0xC0); // free run + PB7
        v.write(4, 3);
        v.write(5, 0);
        assert_eq!(v.pb_out() & 0x80, 0);
        let mut irqs = vec![];
        let mut pb7 = vec![];
        for c in 1..=30u32 {
            v.tick();
            if v.peek(13) & IFR_T1 != 0 { irqs.push(c); v.write(13, IFR_T1); }
            pb7.push(v.pb_out() >> 7);
        }
        assert_eq!(irqs, vec![5, 10, 15, 20, 25, 30]); // N+2 = 5
        assert_eq!(pb7[3], 0);
        assert_eq!(pb7[4], 1);
        assert_eq!(pb7[9], 0);
    }

    #[test]
    fn t1_latch_write_does_not_restart() {
        let mut v = Via::new();
        v.write(11, 0x40);
        v.write(4, 10);
        v.write(5, 0);
        v.tick();
        v.tick();
        v.write(6, 2);
        v.write(7, 0); // only latch
        let mut irqs = vec![];
        for c in 3..=30 { v.tick(); if v.peek(13) & IFR_T1 != 0 { irqs.push(c); v.write(13, 0x7F); } }
        // first underflow from 10 (cycle 12), then period of 4 with the new latch
        assert_eq!(irqs, vec![12, 16, 20, 24, 28]);
    }

    #[test]
    fn t2_one_shot_and_continue() {
        let mut v = Via::new();
        v.write(8, 4);
        v.write(9, 0);
        let mut vals = vec![];
        for c in 1..=8 {
            v.tick();
            vals.push(v.peek(8) as u16 | (v.peek(9) as u16) << 8);
            assert_eq!(v.peek(13) & IFR_T2 != 0, c >= 6);
        }
        assert_eq!(vals, vec![4, 3, 2, 1, 0, 0xFFFF, 0xFFFE, 0xFFFD]);
        v.read(8);
        assert_eq!(v.peek(13) & IFR_T2, 0);
        // no further interrupt after wrap
        for _ in 0..70000 { v.tick(); }
        assert_eq!(v.peek(13) & IFR_T2, 0);
    }

    #[test]
    fn t2_pulse_count() {
        let mut v = Via::new();
        v.write(11, 0x20);
        v.write(8, 3);
        v.write(9, 0);
        v.tick();
        for i in 0..3 {
            assert_eq!(v.peek(13) & IFR_T2, 0);
            v.pb_in = 0xBF; v.tick(); v.tick();
            v.pb_in = 0xFF; v.tick(); v.tick();
            assert_eq!(v.peek(8), 2 - i);
        }
        assert_ne!(v.peek(13) & IFR_T2, 0);
    }

    #[test]
    fn ifr_ier() {
        let mut v = Via::new();
        v.write(14, 0x80 | IFR_CA1 | IFR_T1);
        assert_eq!(v.peek(14), 0x80 | IFR_CA1 | IFR_T1);
        v.write(14, IFR_T1);
        assert_eq!(v.peek(14), 0x80 | IFR_CA1);
        v.set_ca1(false); // negative edge active (PCR bit0 = 0)
        assert_eq!(v.peek(13), 0x80 | IFR_CA1);
        assert!(v.irq());
        v.write(13, IFR_CA1);
        assert!(!v.irq());
        assert_eq!(v.peek(13), 0);
    }

    #[test]
    fn ca1_latch_and_handshake() {
        let mut v = Via::new();
        v.write(12, 0x01 | 0x08); // CA1 positive edge, CA2 handshake output
        v.write(11, 0x01); // PA latching
        v.pa_in = 0x5A;
        v.set_ca1(false);
        assert_eq!(v.peek(13) & IFR_CA1, 0);
        v.set_ca1(true);
        assert_ne!(v.peek(13) & IFR_CA1, 0);
        v.pa_in = 0x00;
        assert_eq!(v.read(1), 0x5A);
        assert_eq!(v.peek(13) & IFR_CA1, 0);
        assert!(!v.ca2_out()); // handshake: low after read
        v.set_ca1(false);
        assert!(!v.ca2_out());
        v.set_ca1(true);
        assert!(v.ca2_out()); // released by active CA1 edge
    }

    #[test]
    fn ca2_pulse_and_manual_cb2() {
        let mut v = Via::new();
        v.write(12, 0x0A | 0xC0); // CA2 pulse, CB2 manual low
        assert!(!v.cb2_out());
        v.write(12, 0x0A | 0xE0);
        assert!(v.cb2_out());
        assert!(v.ca2_out());
        v.write(1, 0);
        assert!(!v.ca2_out());
        v.tick();
        assert!(!v.ca2_out());
        v.tick();
        assert!(v.ca2_out());
        // reg 15 has no handshake
        v.write(15, 0);
        assert!(v.ca2_out());
    }

    #[test]
    fn ca2_cb2_input_edges() {
        let mut v = Via::new();
        v.write(12, 0x04 | 0x00); // CA2 input positive, CB2 input negative
        v.set_ca2(false);
        assert_eq!(v.peek(13) & IFR_CA2, 0);
        v.set_ca2(true);
        assert_ne!(v.peek(13) & IFR_CA2, 0);
        v.set_cb2(false);
        assert_ne!(v.peek(13) & IFR_CB2, 0);
        v.read(1);
        assert_eq!(v.peek(13) & IFR_CA2, 0);
        v.write(12, 0x02); // CA2 independent negative: reading ORA keeps flag
        v.set_ca2(false);
        v.read(1);
        assert_ne!(v.peek(13) & IFR_CA2, 0);
    }

    #[test]
    fn ports_and_ddr() {
        let mut v = Via::new();
        v.write(2, 0x0F);
        v.write(0, 0xA5);
        v.pb_in = 0x3C;
        assert_eq!(v.read(0), 0x35);
        assert_eq!(v.pb_out(), 0xF5);
        v.write(3, 0xFF);
        v.write(1, 0x81);
        assert_eq!(v.pa_out(), 0x81);
    }

    #[test]
    fn shift_register_out_phi2() {
        let mut v = Via::new();
        v.write(11, 0x18); // shift out under phi2
        v.write(10, 0b1011_0001);
        let mut bits = vec![];
        let mut last_clk = v.sr_clk;
        for _ in 0..16 {
            v.tick();
            if v.sr_clk && !last_clk { bits.push(v.cb2_out() as u8); }
            last_clk = v.sr_clk;
        }
        assert_eq!(bits, vec![1, 0, 1, 1, 0, 0, 0, 1]);
        assert_ne!(v.peek(13) & IFR_SR, 0);
    }

    fn t2(v: &Via) -> u16 { v.peek(8) as u16 | (v.peek(9) as u16) << 8 }

    #[test]
    fn t2_mode_switch_takes_a_cycle() {
        // via1 G: T2 stopped (PB6 mode) at 0; switching to clock mode holds 0 for one cycle.
        let mut v = Via::new();
        v.write(11, 0x20);
        v.write(8, 0);
        v.write(9, 0);
        v.tick();
        v.write(11, 0x00);
        let mut seen = vec![];
        for _ in 0..4 { v.tick(); seen.push(t2(&v)); }
        assert_eq!(seen, vec![0, 0xFFFF, 0xFFFE, 0xFFFD]);
        // Stopping: one more decrement, then the counter holds.
        v.write(11, 0x20);
        v.tick();
        assert_eq!(t2(&v), 0xFFFC);
        v.tick();
        v.tick();
        assert_eq!(t2(&v), 0xFFFC);
    }

    #[test]
    fn t1_free_run_needs_t1ch_write() {
        // via3a: after a one-shot underflow, selecting free-run does not bring interrupts back.
        let mut v = Via::new();
        v.write(4, 2);
        v.write(5, 0);
        for _ in 0..10 { v.tick(); }
        assert_ne!(v.peek(13) & IFR_T1, 0);
        v.write(13, IFR_T1);
        v.write(11, 0x40);
        for _ in 0..50 { v.tick(); assert_eq!(v.peek(13) & IFR_T1, 0); }
        v.write(5, 0);
        let mut n = 0;
        for _ in 0..50 { v.tick(); if v.peek(13) & IFR_T1 != 0 { n += 1; v.write(13, IFR_T1); } }
        assert_eq!(n, 12); // period 2+2
    }

    #[test]
    fn t2_eight_bit_mode() {
        // via20: SR free-run under T2. Low byte N..0, FF, reload (period N+2); the high byte
        // counts low underflows and 0000 -> FFFF raises the T2 interrupt once.
        let mut v = Via::new();
        v.write(11, 0x10);
        v.write(8, 2);
        v.write(9, 1);
        let mut seen = vec![];
        let mut irq = vec![];
        for c in 1..=14 {
            v.tick();
            seen.push(t2(&v));
            if v.peek(13) & IFR_T2 != 0 { irq.push(c); v.write(13, IFR_T2); }
        }
        assert_eq!(seen, vec![0x102, 0x101, 0x100, 0x0FF, 0x002, 0x001, 0x000, 0xFFFF, 0xFF02, 0xFF01, 0xFF00, 0xFEFF, 0xFE02, 0xFE01]);
        assert_eq!(irq, vec![8]);
    }
}
