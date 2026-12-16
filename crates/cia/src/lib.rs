//! c64-cia: MOS 6526 ("old" revision), cycle based.
//!
//! # Cycle relations (contract order: `tick()` first, then the CPU access of the same cycle)
//!
//! Notation: "cycle N" = the cycle in which the CPU performs the access (after `tick()` of N).
//! "tick N+k" = the `tick()` call of the k-th cycle after it.
//!
//! * Timer start: write CRA/CRB with START at cycle N. tick N+1 samples START (pipeline stage
//!   "en"), tick N+2 performs the first decrement. A read in cycle N+1 still returns the latch
//!   value, a read in cycle N+2 returns latch-1 (first decrement VISIBLE 2 cycles after the write).
//! * Stop: write START=0 at cycle M: tick M+1 still decrements once (the stage is still armed),
//!   from tick M+2 on the counter is frozen.
//! * Force load (CR bit 4) and "write latch high while stopped": applied in tick N+1 (a read in
//!   cycle N+1 sees the new counter; that tick does not decrement).
//! * Underflow in tick t: counter == 0 and a decrement is due. The counter is reloaded in the same
//!   tick, so it shows 0 in cycle t-1 and latch in cycle t; a period is latch+1 cycles. The ICR flag
//!   is set in tick t (readable in cycle t). One-shot clears START in tick t.
//! * IRQ line: `irq()` becomes true in tick t+1 (one cycle after the flag), i.e. the CPU sees it
//!   when `set_irq` is evaluated after tick t+1. Mask writes (ICR $0D) take effect on the line in
//!   the next tick as well (set and clear). Reading ICR clears flags and the line at once.
//! * Timer B counting timer A underflows: A underflows in tick t, B decrements in tick t+1
//!   (cascade delay of one cycle). In CNT modes the same: CNT edge seen in tick t, decrement t+1.
//! * Timer B bug (old 6526, modelled): an ICR read in cycle t-1 (the cycle in which the counter of
//!   B shows 0, i.e. "in the cycle of the underflow" in datasheet terms) loses the TB flag set in
//!   tick t completely. A read in cycle t-2 ("just before") keeps the flag but delays the line by
//!   one extra cycle (true in tick t+2). For all other sources (TA, SP, TOD alarm) a read in
//!   cycle t-1 likewise delays the line by one extra cycle.
//! * PB6/PB7: pulse = high for exactly the cycle of the underflow tick (visible after tick t,
//!   gone after tick t+1). Toggle flips in tick t; it is set high when START goes 0 -> 1.
//! * TOD: pin pulses (50/60 Hz, `set_tod_hz`) are derived from the 985248 Hz clock by an integer
//!   accumulator (acc += hz; pulse when acc >= 985248). CRA bit 7 selects 5 or 6 pulses per tenth.
//! * SDR output: each timer A underflow is one CNT edge (falling on odd, rising on even), 16
//!   underflows per byte, SP flag set in the tick of the 16th underflow.

use c64_common::impl_snap;

const PHI2_HZ: u32 = 985_248;

#[derive(Clone, Default, Debug, PartialEq)]
struct Timer {
    cnt: u16,
    latch: u16,
    cr: u8,
    /// count pipeline: `p1` = sampled START & event, `p2` = one cycle later; decrement on `p2`
    p1: bool,
    p2: bool,
    /// force load pipeline (first load in the second tick after the write)
    fl1: bool,
    fl2: bool,
    /// load again in the next tick (a load always lasts two cycles)
    ld2: bool,
    toggle: bool,
    pulse: bool,
}
impl_snap!(Timer { cnt, latch, cr, p1, p2, fl1, fl2, ld2, toggle, pulse });

impl Timer {
    /// One cycle. `event`: count event of this cycle. Returns true on underflow.
    #[inline]
    fn step(&mut self, event: bool) -> bool {
        let count = self.p2;
        self.p2 = self.p1;
        self.p1 = self.cr & 1 != 0 && event;
        self.pulse = false;
        let load = self.fl2 || self.ld2;
        self.ld2 = self.fl2;
        self.fl2 = self.fl1;
        self.fl1 = false;
        if load {
            self.cnt = self.latch;
            return false;
        }
        if count && self.cnt != 0 {
            self.cnt -= 1;
        }
        if self.cnt != 0 || !self.p2 {
            return false;
        }
        // underflow: counter is zero and another count is on its way
        self.cnt = self.latch;
        self.ld2 = true;
        if self.cr & 8 != 0 {
            self.cr &= !1;
            self.p1 = false;
            self.p2 = false;
        }
        self.toggle = !self.toggle;
        self.pulse = true;
        true
    }
    fn out(&self) -> bool {
        if self.cr & 4 != 0 { self.toggle } else { self.pulse }
    }
    fn write_cr(&mut self, val: u8) {
        if val & 0x10 != 0 {
            self.fl1 = true;
        }
        let new = val & !0x10;
        if new & 1 != 0 && self.cr & 1 == 0 {
            self.toggle = true;
        }
        self.cr = new;
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Cia {
    pr: [u8; 2],
    ddr: [u8; 2],
    ta: Timer,
    tb: Timer,
    icr_data: u8,
    icr_mask: u8,
    irq_line: bool,
    hold: bool,
    rd_hist: u8,
    flag_low: bool,
    cnt_level: bool,
    cnt_edge: bool,
    sp_in: bool,
    // serial
    sdr: u8,
    shift: u8,
    tx_buf: bool,
    tx_cnt: u8,
    cnt_out: bool,
    sp_out: bool,
    rx_shift: u8,
    rx_cnt: u8,
    // TOD
    tod: [u8; 4],
    alarm: [u8; 4],
    tlatch: [u8; 4],
    latched: bool,
    tod_stop: bool,
    tod_div: u8,
    tod_acc: u32,
    tod_hz: u32,
}
impl_snap!(Cia {
    pr, ddr, ta, tb, icr_data, icr_mask, irq_line, hold, rd_hist, flag_low, cnt_level, cnt_edge, sp_in,
    sdr, shift, tx_buf, tx_cnt, cnt_out, sp_out, rx_shift, rx_cnt,
    tod, alarm, tlatch, latched, tod_stop, tod_div, tod_acc, tod_hz
});

fn bcd_inc(x: u8) -> u8 {
    if x & 0x0f == 9 { (x & 0xf0).wrapping_add(0x10) } else { x + 1 }
}

impl Cia {
    pub fn new() -> Self {
        let mut c = Self::default();
        c.reset();
        c
    }

    /// Reset: all registers 0, TOD running at 01:00:00.0 AM, CNT pulled high, FLAG idle high.
    pub fn reset(&mut self) {
        let hz = if self.tod_hz == 0 { 60 } else { self.tod_hz };
        *self = Self::default();
        self.tod_hz = hz;
        self.tod[3] = 0x01;
        self.cnt_level = true;
        self.cnt_out = true;
        self.sp_in = true;
    }

    pub fn irq(&self) -> bool { self.irq_line }
    pub fn set_tod_hz(&mut self, hz: u32) { self.tod_hz = hz.min(PHI2_HZ - 1); }

    /// Level of the CNT pin from outside (rising edges count / clock serial input).
    pub fn set_cnt(&mut self, level: bool) {
        if level && !self.cnt_level { self.cnt_edge = true; }
        self.cnt_level = level;
    }
    pub fn set_sp(&mut self, level: bool) { self.sp_in = level; }
    /// CNT / SP pin levels driven by the serial output.
    pub fn cnt_out(&self) -> bool { self.cnt_out }
    pub fn sp_out(&self) -> bool { self.sp_out }

    /// Falling edge on /FLAG sets ICR bit 4.
    pub fn set_flag(&mut self, low: bool) {
        if low && !self.flag_low { self.icr_data |= 0x10; }
        self.flag_low = low;
    }

    pub fn tick(&mut self) {
        // IR (ICR bit 7, IRQ line) follows flags & mask one cycle later.
        if self.icr_data & self.icr_mask & 0x1f != 0 {
            self.irq_line = true;
        }
        let prev = self.rd_hist & 1 != 0;
        let prev2 = self.rd_hist & 2 != 0;
        self.rd_hist = (self.rd_hist << 1) & 3;

        let edge = std::mem::take(&mut self.cnt_edge);
        let ev_a = if self.ta.cr & 0x20 != 0 { edge } else { true };
        let uf_a = self.ta.step(ev_a);
        let ev_b = match (self.tb.cr >> 5) & 3 {
            0 => true,
            1 => edge,
            2 => uf_a,
            _ => uf_a && self.cnt_level,
        };
        let uf_b = self.tb.step(ev_b);

        let mut set = 0u8;
        let _ = prev2;
        if uf_a {
            set |= 1;
            if self.ta.cr & 0x40 != 0 && self.tx_step() { set |= 8; }
        }
        if uf_b {
            if prev {
                // timer B bug: flag lost
            } else {
                set |= 2;
            }
        }
        if edge && self.ta.cr & 0x40 == 0 {
            self.rx_shift = (self.rx_shift << 1) | self.sp_in as u8;
            self.rx_cnt += 1;
            if self.rx_cnt == 8 {
                self.rx_cnt = 0;
                self.sdr = self.rx_shift;
                set |= 8;
            }
        }

        // TOD
        if self.tod_hz != 0 {
            self.tod_acc += self.tod_hz;
            if self.tod_acc >= PHI2_HZ {
                self.tod_acc -= PHI2_HZ;
                self.tod_div += 1;
                let per = if self.ta.cr & 0x80 != 0 { 5 } else { 6 };
                if self.tod_div >= per {
                    self.tod_div = 0;
                    if self.tod_tenth() { set |= 4; }
                }
            }
        }

        self.icr_data |= set;
    }

    fn line_off(&mut self) {
        self.irq_line = false;
        self.hold = false;
    }

    /// One serial output step on a timer A underflow. Returns true when a byte is complete.
    fn tx_step(&mut self) -> bool {
        if self.tx_cnt == 0 {
            if !self.tx_buf { return false; }
            self.shift = self.sdr;
            self.tx_buf = false;
        }
        self.tx_cnt += 1;
        if self.tx_cnt & 1 == 1 {
            self.cnt_out = false;
            self.sp_out = self.shift & 0x80 != 0;
            false
        } else {
            self.cnt_out = true;
            self.shift <<= 1;
            if self.tx_cnt == 16 {
                self.tx_cnt = 0;
                return true;
            }
            false
        }
    }

    /// Advance TOD by a tenth; returns true when the alarm matches afterwards.
    fn tod_tenth(&mut self) -> bool {
        if self.tod_stop { return false; }
        let t = &mut self.tod;
        if t[0] < 9 {
            t[0] += 1;
        } else {
            t[0] = 0;
            if t[1] != 0x59 {
                t[1] = bcd_inc(t[1]);
            } else {
                t[1] = 0;
                if t[2] != 0x59 {
                    t[2] = bcd_inc(t[2]);
                } else {
                    t[2] = 0;
                    let pm = t[3] & 0x80;
                    let h = t[3] & 0x1f;
                    t[3] = match h {
                        0x12 => 0x01 | pm,
                        0x11 => 0x12 | (pm ^ 0x80),
                        _ => bcd_inc(h) | pm,
                    };
                }
            }
        }
        self.tod == self.alarm
    }

    fn pb_levels(&self) -> (u8, u8) {
        // (output level of each bit, mask of bits driven)
        let mut lv = self.pr[1];
        let mut drv = self.ddr[1];
        if self.ta.cr & 2 != 0 {
            drv |= 0x40;
            lv = (lv & !0x40) | ((self.ta.out() as u8) << 6);
        }
        if self.tb.cr & 2 != 0 {
            drv |= 0x80;
            lv = (lv & !0x80) | ((self.tb.out() as u8) << 7);
        }
        (lv, drv)
    }

    pub fn pa_out(&self) -> u8 { self.pr[0] | !self.ddr[0] }
    pub fn pb_out(&self) -> u8 {
        let (lv, drv) = self.pb_levels();
        lv | !drv
    }

    pub fn peek(&self, reg: u8, pa_in: u8, pb_in: u8) -> u8 {
        match reg & 15 {
            // Gelesen wird der Pegel am Pin: auch ein Ausgang auf High liest 0, wenn ihn
            // eine Taste oder ein Joystick auf Low zieht.
            0 => self.pa_out() & pa_in,
            // Ausnahme: ein auf PB6/PB7 geschalteter Timer ueberlagert den Pin.
            1 => {
                let timer = (self.ta.cr & 2) << 5 | (self.tb.cr & 2) << 6;
                self.pb_out() & (pb_in | timer)
            }
            2 => self.ddr[0],
            3 => self.ddr[1],
            4 => self.ta.cnt as u8,
            5 => (self.ta.cnt >> 8) as u8,
            6 => self.tb.cnt as u8,
            7 => (self.tb.cnt >> 8) as u8,
            r @ 8..=11 => {
                let i = (r - 8) as usize;
                if self.latched { self.tlatch[i] } else if i == 3 { self.tod[3] } else { self.tod[i] }
            }
            12 => self.sdr,
            13 => {
                let b7 = if self.irq_line { 0x80 } else { 0 };
                (self.icr_data & 0x1f) | b7
            }
            14 => self.ta.cr,
            _ => self.tb.cr,
        }
    }

    pub fn read(&mut self, reg: u8, pa_in: u8, pb_in: u8) -> u8 {
        let reg = reg & 15;
        let v = self.peek(reg, pa_in, pb_in);
        match reg {
            11 => {
                if !self.latched {
                    self.tlatch = self.tod;
                    self.latched = true;
                }
                return self.tlatch[3];
            }
            8 => self.latched = false,
            13 => {
                self.icr_data = 0;
                self.irq_line = false;
                self.hold = false;
                self.rd_hist |= 1;
            }
            _ => {}
        }
        v
    }

    pub fn write(&mut self, reg: u8, val: u8) {
        match reg & 15 {
            0 => self.pr[0] = val,
            1 => self.pr[1] = val,
            2 => self.ddr[0] = val,
            3 => self.ddr[1] = val,
            4 => self.ta.latch = (self.ta.latch & 0xff00) | val as u16,
            5 => {
                self.ta.latch = (self.ta.latch & 0x00ff) | ((val as u16) << 8);
                if self.ta.cr & 1 == 0 { self.ta.fl1 = true; }
            }
            6 => self.tb.latch = (self.tb.latch & 0xff00) | val as u16,
            7 => {
                self.tb.latch = (self.tb.latch & 0x00ff) | ((val as u16) << 8);
                if self.tb.cr & 1 == 0 { self.tb.fl1 = true; }
            }
            r @ 8..=11 => self.write_tod((r - 8) as usize, val),
            12 => {
                self.sdr = val;
                if self.ta.cr & 0x40 != 0 { self.tx_buf = true; }
            }
            13 => {
                if val & 0x80 != 0 { self.icr_mask |= val & 0x1f; } else { self.icr_mask &= !(val & 0x1f); }
            }
            14 => self.ta.write_cr(val),
            _ => self.tb.write_cr(val),
        }
    }

    fn write_tod(&mut self, i: usize, val: u8) {
        let mut v = match i {
            0 => val & 0x0f,
            1 | 2 => val & 0x7f,
            _ => val & 0x9f,
        };
        // 12 o'clock quirk: AM/PM flag flips when 12 is written.
        if i == 3 && v & 0x1f == 0x12 { v ^= 0x80; }
        if self.tb.cr & 0x80 != 0 {
            self.alarm[i] = v;
            return;
        }
        self.tod[i] = v;
        if i == 3 {
            self.tod_stop = true;
        } else if i == 0 {
            self.tod_stop = false;
            self.tod_div = 0;
            self.tod_acc = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use c64_common::{Snap, Snapper};

    const ICR: u8 = 13;
    const CRA: u8 = 14;
    const CRB: u8 = 15;

    /// Write in a new cycle (tick, then access).
    fn w(c: &mut Cia, reg: u8, v: u8) { c.tick(); c.write(reg, v); }
    fn pk(c: &Cia, reg: u8) -> u8 { c.peek(reg, 0xff, 0xff) }
    fn ticks(c: &mut Cia, n: u32) { for _ in 0..n { c.tick(); } }
    fn set_latch_a(c: &mut Cia, v: u16) { w(c, 4, v as u8); w(c, 5, (v >> 8) as u8); }
    fn set_latch_b(c: &mut Cia, v: u16) { w(c, 6, v as u8); w(c, 7, (v >> 8) as u8); }
    fn cnt_a(c: &Cia) -> u16 { pk(c, 4) as u16 | (pk(c, 5) as u16) << 8 }
    fn cnt_b(c: &Cia) -> u16 { pk(c, 6) as u16 | (pk(c, 7) as u16) << 8 }

    #[test]
    fn start_delay_first_decrement_two_cycles_after_write() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 10);
        // hi write while stopped loads the counter in the next tick.
        c.tick();
        assert_eq!(cnt_a(&c), 10);
        w(&mut c, CRA, 1); // cycle N
        c.tick(); // N+1: START sampled
        assert_eq!(cnt_a(&c), 10);
        c.tick(); // N+2: first decrement
        assert_eq!(cnt_a(&c), 9);
        c.tick(); // N+3
        assert_eq!(cnt_a(&c), 8);
    }

    #[test]
    fn latch_write_while_stopped_loads_counter_only_on_high() {
        let mut c = Cia::new();
        w(&mut c, 4, 0x34);
        c.tick();
        assert_eq!(cnt_a(&c), 0); // low byte alone does not load
        w(&mut c, 5, 0x12);
        c.tick();
        assert_eq!(cnt_a(&c), 0x1234);
        // running: high write does not load
        w(&mut c, CRA, 1);
        ticks(&mut c, 3); // N+1 .. N+3 -> two decrements (N+2, N+3)
        assert_eq!(cnt_a(&c), 0x1232);
        w(&mut c, 5, 0x55); // N+4 (tick decrements to 0x1231, then the write)
        c.tick(); // N+5
        assert_eq!(cnt_a(&c), 0x1230);
    }

    #[test]
    fn continuous_period_is_latch_plus_one() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, CRA, 1); // N
        // counter at N+k: k=1:3 2:2 3:1 4:0 5:3(underflow, flag) 6:2 7:1 8:0 9:3(underflow)
        let exp = [3u16, 2, 1, 0, 3, 2, 1, 0, 3, 2, 1, 0, 3];
        let mut flags = vec![];
        for (i, e) in exp.iter().enumerate() {
            c.tick();
            assert_eq!(cnt_a(&c), *e, "k={}", i + 1);
            if pk(&c, ICR) & 1 != 0 {
                flags.push(i + 1);
                c.read(ICR, 0, 0);
            }
        }
        assert_eq!(flags, vec![5, 9, 13]);
    }

    #[test]
    fn one_shot_stops_after_underflow() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, CRA, 0x09); // N, one-shot + start
        ticks(&mut c, 4); // N+4: counter 0
        assert_eq!(cnt_a(&c), 0);
        assert_eq!(pk(&c, ICR) & 1, 0);
        c.tick(); // N+5: underflow, reload, START cleared
        assert_eq!(cnt_a(&c), 3);
        assert_eq!(pk(&c, ICR) & 1, 1);
        assert_eq!(pk(&c, CRA), 0x08);
        c.read(ICR, 0, 0);
        ticks(&mut c, 20);
        assert_eq!(cnt_a(&c), 3);
        assert_eq!(pk(&c, ICR), 0);
    }

    #[test]
    fn stop_takes_effect_one_decrement_later() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 100);
        w(&mut c, CRA, 1); // N
        ticks(&mut c, 2);
        assert_eq!(cnt_a(&c), 99); // N+2
        c.tick(); // N+3 -> 98
        c.write(CRA, 0); // M = N+3
        c.tick(); // M+1: still armed -> 97
        assert_eq!(cnt_a(&c), 97);
        ticks(&mut c, 5);
        assert_eq!(cnt_a(&c), 97);
    }

    #[test]
    fn force_load_while_running() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 100);
        w(&mut c, CRA, 1);
        ticks(&mut c, 10);
        w(&mut c, 4, 50);
        w(&mut c, 5, 0); // running: no load
        w(&mut c, CRA, 0x11); // M, force load + start
        c.tick(); // M+1: load wins, no decrement
        assert_eq!(cnt_a(&c), 50);
        c.tick(); // M+2
        assert_eq!(cnt_a(&c), 49);
        assert_eq!(pk(&c, CRA), 0x01); // strobe bit not stored
    }

    #[test]
    fn timer_b_cascade_counts_a_underflows() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 2); // period 3
        set_latch_b(&mut c, 5);
        c.tick();
        w(&mut c, CRB, 0x41); // N: B start, count A underflows
        w(&mut c, CRA, 0x01); // N+1 -> A start sampled at N+2
        // A: start at N'=N+1: dec N+3 (2->1), N+4 (1->0), underflow N+5 (reload 2), then every 3.
        // B decrements one tick after each A underflow: N+6, N+9, N+12, N+15, N+18; underflow at N+21.
        let mut b_vals = vec![];
        let mut flag_b = None;
        for k in 2..=22 {
            c.tick();
            b_vals.push((k, cnt_b(&c)));
            if flag_b.is_none() && pk(&c, ICR) & 2 != 0 { flag_b = Some(k); }
        }
        let at = |k: u32| b_vals.iter().find(|x| x.0 == k).unwrap().1;
        assert_eq!(at(5), 5);
        assert_eq!(at(6), 4);
        assert_eq!(at(8), 4);
        assert_eq!(at(9), 3);
        assert_eq!(at(12), 2);
        assert_eq!(at(15), 1);
        assert_eq!(at(18), 0);
        assert_eq!(at(20), 0);
        assert_eq!(flag_b, Some(21));
        assert_eq!(at(21), 5); // reloaded
    }

    #[test]
    fn cnt_mode_counts_rising_edges_and_mode3_gates_with_cnt() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, CRA, 0x21);
        ticks(&mut c, 20);
        assert_eq!(cnt_a(&c), 3); // CNT pulled high, no edges
        c.set_cnt(false);
        c.tick();
        assert_eq!(cnt_a(&c), 3); // falling edge ignored
        c.set_cnt(true);
        c.tick(); // edge consumed, decrement armed
        assert_eq!(cnt_a(&c), 3);
        c.tick(); // decrement
        assert_eq!(cnt_a(&c), 2);
        c.tick();
        assert_eq!(cnt_a(&c), 2);

        // Timer B mode 3: A underflow counts only while CNT is high.
        let mut c = Cia::new();
        set_latch_a(&mut c, 1);
        set_latch_b(&mut c, 9);
        c.tick();
        w(&mut c, CRB, 0x61);
        c.set_cnt(false);
        w(&mut c, CRA, 1);
        ticks(&mut c, 30);
        assert_eq!(cnt_b(&c), 9);
        c.set_cnt(true); // rising edge but B counts underflows only (mode 3)
        ticks(&mut c, 10);
        assert!(cnt_b(&c) < 9);
    }

    #[test]
    fn irq_line_one_cycle_after_flag_and_read_clears() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, ICR, 0x81);
        w(&mut c, CRA, 1); // N
        ticks(&mut c, 4); // N+4
        assert!(!c.irq());
        c.tick(); // N+5 flag
        assert_eq!(pk(&c, ICR), 0x81);
        assert!(!c.irq());
        c.tick(); // N+6 line
        assert!(c.irq());
        assert_eq!(c.read(ICR, 0, 0), 0x81);
        assert!(!c.irq());
        assert_eq!(pk(&c, ICR), 0);
        c.tick();
        assert!(!c.irq());
    }

    #[test]
    fn mask_write_delay() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 0);
        w(&mut c, CRA, 0x09);
        ticks(&mut c, 4);
        assert_eq!(pk(&c, ICR), 1);
        assert!(!c.irq()); // mask 0
        w(&mut c, ICR, 0x81); // cycle M
        assert!(!c.irq());
        c.tick(); // M+1
        assert!(c.irq());
        w(&mut c, ICR, 0x01); // clear mask at K
        assert!(c.irq()); // line still up until next tick
        c.tick();
        assert!(!c.irq());
    }

    /// Timer B (latch 3) started at N underflows in tick N+5.
    fn b_setup() -> Cia {
        let mut c = Cia::new();
        set_latch_b(&mut c, 3);
        w(&mut c, ICR, 0x82);
        w(&mut c, CRB, 1); // N
        c
    }

    #[test]
    fn timer_b_read_race_control_and_bug() {
        // control: no read -> flag at N+5, line at N+6
        let mut c = b_setup();
        ticks(&mut c, 4);
        c.tick();
        assert_eq!(pk(&c, ICR), 0x82);
        c.tick();
        assert!(c.irq());

        // read in cycle N+4 (counter shows 0): flag lost
        let mut c = b_setup();
        ticks(&mut c, 3);
        c.tick(); // N+4
        assert_eq!(cnt_b(&c), 0);
        c.read(ICR, 0, 0);
        c.tick(); // N+5: underflow, flag lost
        assert_eq!(cnt_b(&c), 3);
        assert_eq!(pk(&c, ICR), 0);
        ticks(&mut c, 3); // N+8
        assert!(!c.irq());
        c.tick(); // N+9: next underflow works normally
        assert_eq!(pk(&c, ICR), 0x82);

        // read in cycle N+3 ("just before"): flag kept, line one cycle later (N+7)
        let mut c = b_setup();
        ticks(&mut c, 2);
        c.tick(); // N+3
        c.read(ICR, 0, 0);
        c.tick(); // N+4
        c.tick(); // N+5
        assert_eq!(pk(&c, ICR), 0x82);
        c.tick(); // N+6
        assert!(!c.irq());
        c.tick(); // N+7
        assert!(c.irq());
    }

    #[test]
    fn timer_a_read_before_flag_delays_line() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, ICR, 0x81);
        w(&mut c, CRA, 1); // N
        ticks(&mut c, 3);
        c.tick(); // N+4
        c.read(ICR, 0, 0);
        c.tick(); // N+5 flag kept
        assert_eq!(pk(&c, ICR), 0x81);
        c.tick(); // N+6
        assert!(!c.irq());
        c.tick(); // N+7
        assert!(c.irq());
    }

    #[test]
    fn pb6_pb7_toggle_and_pulse() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 1); // period 2
        w(&mut c, CRA, 0x07); // N: start, PBON, toggle -> toggle high at start
        assert_eq!(c.pb_out() & 0x40, 0x40);
        c.tick(); // N+1
        c.tick(); // N+2: 1->0
        assert_eq!(c.pb_out() & 0x40, 0x40);
        c.tick(); // N+3: underflow -> toggle low
        assert_eq!(c.pb_out() & 0x40, 0);
        c.tick(); // N+4
        assert_eq!(c.pb_out() & 0x40, 0);
        c.tick(); // N+5 underflow -> high
        assert_eq!(c.pb_out() & 0x40, 0x40);
        // PBON overrides DDR: reading port B shows the timer level even for input bit
        assert_eq!(c.peek(1, 0, 0x00) & 0x40, 0x40);

        let mut c = Cia::new();
        set_latch_b(&mut c, 1);
        w(&mut c, CRB, 0x03); // pulse mode PB7
        assert_eq!(c.pb_out() & 0x80, 0);
        c.tick();
        c.tick();
        assert_eq!(c.pb_out() & 0x80, 0);
        c.tick(); // N+3 underflow: pulse
        assert_eq!(c.pb_out() & 0x80, 0x80);
        c.tick();
        assert_eq!(c.pb_out() & 0x80, 0);
        c.tick(); // N+5
        assert_eq!(c.pb_out() & 0x80, 0x80);
    }

    #[test]
    fn ports_and_ddr() {
        let mut c = Cia::new();
        assert_eq!(c.pa_out(), 0xff);
        c.write(2, 0x0f);
        c.write(0, 0xa5);
        assert_eq!(c.pa_out(), 0xf5);
        assert_eq!(c.peek(0, 0x3f, 0), 0x35); // outputs own level, inputs follow the pins
        assert_eq!(c.peek(0, 0x3c, 0), 0x34); // an output held low from outside reads 0
        c.write(3, 0xff);
        c.write(1, 0x12);
        assert_eq!(c.pb_out(), 0x12);
        assert_eq!(c.peek(1, 0, 0xff), 0x12);
        assert_eq!(c.peek(2, 0, 0), 0x0f);
    }

    #[test]
    fn flag_pin_falling_edge() {
        let mut c = Cia::new();
        c.set_flag(false); // high, no edge
        assert_eq!(pk(&c, ICR), 0);
        c.set_flag(true); // falling edge
        assert_eq!(pk(&c, ICR), 0x10);
        assert_eq!(c.read(ICR, 0, 0), 0x10);
        c.set_flag(true); // still low: no new edge
        assert_eq!(pk(&c, ICR), 0);
        c.set_flag(false);
        c.set_flag(true);
        c.set_flag(true);
        c.write(ICR, 0x90);
        c.tick();
        c.tick();
        assert!(c.irq());
        assert_eq!(c.read(ICR, 0, 0), 0x90);
    }

    fn set_tod(c: &mut Cia, h: u8, m: u8, s: u8, t: u8) {
        c.write(CRB, 0);
        c.write(11, h);
        c.write(10, m);
        c.write(9, s);
        c.write(8, t);
    }

    #[test]
    fn tod_runs_one_second_per_985248_cycles_60hz_and_50hz() {
        let mut c = Cia::new();
        c.set_tod_hz(60);
        set_tod(&mut c, 0x01, 0x00, 0x00, 0x00);
        ticks(&mut c, 985_248);
        assert_eq!((pk(&c, 11), pk(&c, 10), pk(&c, 9), pk(&c, 8)), (0x01, 0, 1, 0));

        let mut c = Cia::new();
        c.set_tod_hz(50);
        c.write(CRA, 0x80); // 5 pulses per tenth
        set_tod(&mut c, 0x01, 0x00, 0x00, 0x00);
        ticks(&mut c, 985_248);
        assert_eq!((pk(&c, 9), pk(&c, 8)), (1, 0));
    }

    #[test]
    fn tod_tenth_timing_exact() {
        let mut c = Cia::new();
        c.set_tod_hz(60);
        set_tod(&mut c, 0x01, 0x00, 0x00, 0x06);
        // pulse k at tick ceil(k*985248/60); 6th pulse at ceil(98524.8) = 98525
        ticks(&mut c, 98_524);
        assert_eq!(pk(&c, 8), 6);
        c.tick();
        assert_eq!(pk(&c, 8), 7);
    }

    #[test]
    fn tod_latch_on_hours_released_by_tenths() {
        let mut c = Cia::new();
        set_tod(&mut c, 0x01, 0x23, 0x45, 0x06);
        assert_eq!(c.read(11, 0, 0), 0x01); // latch
        ticks(&mut c, 200_000); // two tenths pass (197050 ticks)
        assert_eq!(c.read(10, 0, 0), 0x23);
        assert_eq!(c.read(9, 0, 0), 0x45);
        assert_eq!(c.read(8, 0, 0), 0x06); // releases
        assert_eq!(c.read(8, 0, 0), 0x08);
        // peek of hours does not latch
        assert_eq!(pk(&c, 11), 0x01);
    }

    #[test]
    fn tod_stops_on_hours_write_until_tenths() {
        let mut c = Cia::new();
        set_tod(&mut c, 0x01, 0x10, 0x20, 0x00);
        c.write(11, 0x02);
        ticks(&mut c, 300_000);
        assert_eq!((pk(&c, 11), pk(&c, 10), pk(&c, 9), pk(&c, 8)), (0x02, 0x10, 0x20, 0));
        c.write(8, 0);
        ticks(&mut c, 98_525);
        assert_eq!(pk(&c, 8), 1);
    }

    #[test]
    fn tod_alarm_and_12_hour_rollover() {
        let mut c = Cia::new();
        set_tod(&mut c, 0x01, 0x00, 0x00, 0x09);
        c.write(CRB, 0x80);
        c.write(11, 0x01);
        c.write(10, 0);
        c.write(9, 1);
        c.write(8, 0);
        c.write(CRB, 0);
        ticks(&mut c, 98_524);
        assert_eq!(pk(&c, ICR) & 4, 0);
        c.tick();
        assert_eq!(pk(&c, ICR) & 4, 4);
        assert_eq!(pk(&c, 9), 1);
        // alarm registers are separate from the clock
        assert_eq!(pk(&c, 11), 0x01);

        // 11:59:59.9 PM -> 12:00:00.0 AM
        let mut c = Cia::new();
        set_tod(&mut c, 0x91, 0x59, 0x59, 0x09);
        ticks(&mut c, 98_525);
        assert_eq!((pk(&c, 11), pk(&c, 10), pk(&c, 9), pk(&c, 8)), (0x12, 0, 0, 0));

        // writing 12 flips AM/PM (quirk): 0x12 reads back 0x92; 12:59:59.9 PM -> 1:00:00.0 PM
        let mut c = Cia::new();
        set_tod(&mut c, 0x12, 0x59, 0x59, 0x09);
        assert_eq!(pk(&c, 11), 0x92);
        ticks(&mut c, 98_525);
        assert_eq!((pk(&c, 11), pk(&c, 10), pk(&c, 9)), (0x81, 0, 0));
        // 9:59:59.9 AM -> 10:00:00.0
        let mut c = Cia::new();
        set_tod(&mut c, 0x09, 0x59, 0x59, 0x09);
        ticks(&mut c, 98_525);
        assert_eq!(pk(&c, 11), 0x10);
    }

    #[test]
    fn sdr_output_timing_and_back_to_back() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 1);
        w(&mut c, CRA, 0x41); // N: start, serial output
        w(&mut c, 12, 0xa5); // N+1
        // A underflows at N+3, N+5, ... (N+3+2j). Underflow #1 (N+3) is the first falling CNT edge.
        let mut sp_at_fall = vec![];
        let mut flag_at = vec![];
        for k in 2..=70 {
            c.tick();
            let uf = k >= 3 && (k - 3) % 2 == 0;
            if uf {
                let n = (k - 3) / 2 + 1; // underflow number
                if n % 2 == 1 && n <= 15 {
                    assert!(!c.cnt_out());
                    sp_at_fall.push(c.sp_out());
                }
                if n % 2 == 0 && n <= 16 { assert!(c.cnt_out()); }
            }
            if pk(&c, ICR) & 8 != 0 {
                flag_at.push(k);
                c.read(ICR, 0, 0);
            }
            if k == 40 { c.write(12, 0x80); } // second byte queued while idle? (first done at N+33)
        }
        assert_eq!(sp_at_fall, vec![true, false, true, false, false, true, false, true]);
        // first byte done at underflow #16 = N+3+30 = N+33; second byte written at N+40
        // starts at the next underflow N+41 (#1), completes at #16 = N+41+30 = N+71 (> 70)
        assert_eq!(flag_at, vec![33]);
    }

    #[test]
    fn sdr_output_continues_if_buffer_refilled() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 1);
        w(&mut c, CRA, 0x41);
        w(&mut c, 12, 0xff);
        let mut flag_at = vec![];
        for k in 2..=80 {
            c.tick();
            if k == 10 { c.write(12, 0x00); } // queued during transmission
            if pk(&c, ICR) & 8 != 0 {
                flag_at.push(k);
                c.read(ICR, 0, 0);
            }
        }
        // byte 1 ends at N+33, byte 2 starts at N+35 (#1) and ends at N+35+30 = N+65
        assert_eq!(flag_at, vec![33, 65]);
    }

    #[test]
    fn sdr_input_idle_without_clock_and_shift_in() {
        let mut c = Cia::new();
        w(&mut c, CRA, 0x01);
        ticks(&mut c, 2000);
        assert_eq!(pk(&c, ICR) & 8, 0);
        assert_eq!(pk(&c, 12), 0);
        let byte = 0xa5u8;
        for i in (0..8).rev() {
            c.set_sp(byte >> i & 1 != 0);
            c.set_cnt(false);
            c.set_cnt(true);
            assert_eq!(pk(&c, ICR) & 8, 0);
            c.tick();
        }
        assert_eq!(pk(&c, 12), 0xa5);
        assert_eq!(pk(&c, ICR) & 8, 8);
    }

    #[test]
    fn icr_bit7_only_with_mask_and_peek_has_no_side_effect() {
        let mut c = Cia::new();
        c.set_flag(true);
        assert_eq!(c.peek(ICR, 0, 0), 0x10);
        assert_eq!(c.peek(ICR, 0, 0), 0x10);
        c.write(ICR, 0x90);
        assert_eq!(c.peek(ICR, 0, 0), 0x90);
        assert_eq!(c.read(ICR, 0, 0), 0x90);
        assert_eq!(c.read(ICR, 0, 0), 0);
    }

    #[test]
    fn snapshot_roundtrip_is_deterministic_mid_pipeline() {
        fn script(c: &mut Cia, step: u32, log: &mut Vec<u8>) {
            c.tick();
            let k = step;
            match k % 97 {
                3 => c.write(4, (k * 7) as u8),
                4 => c.write(5, 0),
                5 => c.write(6, (k * 3) as u8),
                6 => c.write(7, 0),
                11 => c.write(CRA, 0x03 | if k & 1 != 0 { 8 } else { 0 }),
                12 => c.write(CRB, 0x41 | ((k as u8 & 1) << 2)),
                20 => c.write(ICR, 0x83),
                30 => c.write(12, k as u8),
                40 => c.set_flag(k & 2 != 0),
                _ => {}
            }
            if k % 13 == 0 { log.push(c.read(ICR, 0, 0)); }
            log.push(c.peek(4, 0, 0));
            log.push(c.peek(6, 0, 0));
            log.push(c.irq() as u8 | (c.pb_out() & 0xc0));
            log.push(c.peek(8, 0, 0));
        }
        let mut a = Cia::new();
        a.set_tod_hz(60);
        let mut dummy = vec![];
        for k in 0..1234 { script(&mut a, k, &mut dummy); }
        let mut buf = vec![];
        a.snap(&mut Snapper::save(&mut buf));
        let mut b = Cia::new();
        let mut s = Snapper::load(&buf);
        b.snap(&mut s);
        assert_eq!(s.finish(), Ok(()));
        assert_eq!(a, b);
        let (mut la, mut lb) = (vec![], vec![]);
        for k in 1234..6000 {
            script(&mut a, k, &mut la);
            script(&mut b, k, &mut lb);
        }
        assert_eq!(la, lb);
        assert_eq!(a, b);
        // truncated data is rejected
        let mut s = Snapper::load(&buf[..buf.len() - 1]);
        Cia::new().snap(&mut s);
        assert!(s.finish().is_err());
        // saving is stable
        let (mut b1, mut b2) = (vec![], vec![]);
        a.snap(&mut Snapper::save(&mut b1));
        b.snap(&mut Snapper::save(&mut b2));
        assert_eq!(b1, b2);
    }
}
