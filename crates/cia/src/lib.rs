//! c64-cia: MOS 6526 ("old" revision), cycle based.
//!
//! # Cycle relations (contract order: `tick()` first, then the CPU access of the same cycle)
//!
//! Notation: "cycle N" = the cycle in which the CPU performs the access (after `tick()` of N).
//! A read in cycle N sees the state after tick N. All numbers below were measured against
//! hardware-derived test programs (VICE testprogs: CIA/timerbasics, CIA/reload0, CIA/cia-timer,
//! Lorenz cia1ta/cia1tb/cia1pb6/imr/icr01).
//!
//! * Count pipeline: START (and the count event) is sampled in tick N+1, passes one more stage
//!   and decrements in tick N+3: written at N, a read at N+3 shows the first decrement. Stopping
//!   at M lets the decrements of ticks M+1 and M+2 through.
//! * Zero detection: underflow in a tick in which the counter is 0 (after this tick's decrement)
//!   and another count is already in the pipeline. So a running timer never shows 0
//!   (... 2 1 L L L-1 ..., period latch+1), a stopping timer can stay at 0, and starting a
//!   timer that stands at 0 underflows in tick N+2.
//! * Load: lasts two ticks (counter = latch, no decrement, no zero detection in the second one).
//!   An underflow loads in its own tick and the next. Force load (CR bit 4) and a high-byte
//!   latch write while stopped load in ticks N+2 and N+3; the first of these still decrements
//!   and detects an underflow before the load wins.
//! * One-shot: the mode used at an underflow is CR bit 3 now OR as of the previous tick
//!   (setting acts at once, clearing one cycle late). It clears START and the count pipeline.
//! * ICR: the flag is visible in the tick of the underflow. IR (bit 7, IRQ line) is set one tick
//!   later from flags & mask, where the mask is the one written before the previous tick (a
//!   mask write at M acts at M+2). Only reading ICR clears IR; a read in the flag's own cycle
//!   returns the flag without bit 7 and no IRQ follows.
//! * Timer B bug (old 6526): an ICR read in the cycle before a timer B underflow lets the flag
//!   raise IR as usual, but the flag itself is cleared one cycle later (ICR then reads $80).
//! * Timer B counting timer A underflows / CNT edges: the event enters the count pipeline in
//!   the tick of the underflow (edge), the decrement follows two ticks later.
//! * PB6/PB7: pulse = high for the tick of the underflow. Toggle flips on underflow; START 0->1
//!   sets it high at once and, without force load, again in tick N+2 (winning over an underflow).
//! * TOD: pin pulses (50/60 Hz, `set_tod_hz`) are derived from the 985248 Hz clock by an integer
//!   accumulator (acc += hz; pulse when acc >= 985248), free running. The divider counts pulses
//!   up to 6 and wraps there; it is compared with 5 (CRA bit 7) or 6 only at a pulse. It is reset when the
//!   stopped clock is started by a tenths write. Each digit is a binary counter whose carry is a
//!   comparison by value (9 -> 0 with carry, 59 -> 00, hours 09 -> 10, 12 -> 01, 11 -> 12 flips
//!   PM). After reset the clock stands at 01:00:00.0. The alarm is compared after every change of
//!   time or alarm, writes included; ICR bit 2 is set when the match begins.
//! * SDR output: an idle shift register takes a written byte at once (CNT low, first bit on SP);
//!   each timer A underflow is one CNT edge; the 15th underflow after that is the 8th rising
//!   edge, and ICR bit 3 follows 4 cycles later (or 4 cycles after the next underflow if that
//!   comes earlier).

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
    /// force load pipeline (load in the second tick after the write)
    fl1: bool,
    fl2: bool,
    /// second load cycle: a load always lasts two cycles
    ld2: bool,
    /// one-shot bit as sampled in the previous tick: setting it acts at once, clearing it one cycle late
    os: bool,
    /// START 0->1 sets the toggle output high; without force load it is set again two ticks
    /// later, winning over an underflow there (Lorenz cia1pb6 vs CIA/ciavarious cia10-13)
    ts1: bool,
    ts2: bool,
    toggle: bool,
    pulse: bool,
}
impl_snap!(Timer { cnt, latch, cr, p1, p2, fl1, fl2, ld2, os, ts1, ts2, toggle, pulse });

impl Timer {
    /// One cycle. `event`: count event of this cycle. Returns true on underflow.
    #[inline]
    fn step(&mut self, event: bool) -> bool {
        let count = self.p2;
        self.p2 = self.p1;
        self.p1 = self.cr & 1 != 0 && event;
        self.pulse = false;
        let ts = std::mem::take(&mut self.ts2);
        self.ts2 = std::mem::take(&mut self.ts1);
        self.toggle |= ts;
        let one_shot = self.os || self.cr & 8 != 0;
        self.os = self.cr & 8 != 0;
        let force = self.fl2;
        self.fl2 = self.fl1;
        self.fl1 = false;
        if std::mem::take(&mut self.ld2) {
            // second load cycle: counter held at the latch, no zero detection
            self.cnt = self.latch;
            self.ld2 = force;
            return false;
        }
        if count && self.cnt != 0 {
            self.cnt -= 1;
        }
        // underflow: counter is zero while another count is on its way
        let uf = self.cnt == 0 && self.p2;
        if uf || force {
            self.cnt = self.latch;
            self.ld2 = true;
        }
        if !uf {
            return false;
        }
        if one_shot {
            self.cr &= !1;
            self.p1 = false;
            self.p2 = false;
        }
        self.toggle = !self.toggle || ts;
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
            self.ts1 = val & 0x10 == 0;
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
    /// mask as seen by the interrupt logic: a mask write acts one cycle late
    mask_eff: u8,
    /// bit 0: ICR read in this cycle, bit 1: timer B bug pending, bit 2: IR rose in this tick
    /// although the previous cycle read ICR (only a read in this very cycle sees bit 7)
    rd_hist: u8,
    /// flags taken away by an ICR read in the previous cycle; they still reach IR
    icr_shadow: u8,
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
    /// serial output: ICR bit 3 is set 4 cycles after the underflow that completes a byte; if
    /// the next underflow comes earlier, 4 cycles after that one (bits 0-3: cycles left, bit 4:
    /// that restart is still possible)
    sdr_irq: u8,
    // TOD
    tod: [u8; 4],
    alarm: [u8; 4],
    tlatch: [u8; 4],
    latched: bool,
    tod_stop: bool,
    /// alarm comparator output: ICR bit 2 is set when it becomes true
    alarm_eq: bool,
    tod_div: u8,
    tod_acc: u32,
    tod_hz: u32,
}
impl_snap!(Cia {
    pr, ddr, ta, tb, icr_data, icr_mask, irq_line, mask_eff, rd_hist, icr_shadow, flag_low, cnt_level, cnt_edge, sp_in,
    sdr, shift, tx_buf, tx_cnt, cnt_out, sp_out, rx_shift, rx_cnt, sdr_irq,
    tod, alarm, tlatch, latched, tod_stop, alarm_eq, tod_div, tod_acc, tod_hz
});

/// Seconds/minutes: 4-bit low and 3-bit high digit counter, carries by value comparison.
/// None: 59 -> 00 with carry to the next register.
fn sexa_inc(x: u8) -> Option<u8> {
    if x == 0x59 { return None; }
    Some(if x & 0x0f == 9 { (x + 0x10) & 0x70 } else { (x & 0x70) | ((x + 1) & 0x0f) })
}

impl Cia {
    pub fn new() -> Self {
        let mut c = Self::default();
        c.reset();
        c
    }

    /// Reset (datasheet): registers 0, timer latches all ones, TOD stopped at 01:00:00.0 AM
    /// (CIA/tod/powerup), CNT pulled high, FLAG idle high.
    pub fn reset(&mut self) {
        let hz = if self.tod_hz == 0 { 60 } else { self.tod_hz };
        *self = Self::default();
        self.tod_hz = hz;
        self.tod[3] = 0x01;
        self.tod_stop = true;
        self.ta.latch = 0xffff;
        self.tb.latch = 0xffff;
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
        // A mask bit being set acts one cycle late, a cleared bit at once, except for timer B,
        // whose request still passes the old mask for one cycle (CIA/dd0dtest test 11 for TA,
        // interrupts/cia-int-nmi for TB; same TB path as the timer B bug below).
        let rise = (self.icr_data | self.icr_shadow) & self.mask_eff & (self.icr_mask | 2) & 0x1f != 0;
        self.icr_shadow = 0;
        self.mask_eff = self.icr_mask;
        // Timer B bug (old 6526): the flag of the previous tick has raised IR but is gone now.
        if self.rd_hist & 2 != 0 {
            self.icr_data &= !2;
        }
        // After an ICR read IR is held off for one more cycle: if it rises now (from the flags
        // the read took), the line stays inactive and only a read in this cycle sees bit 7.
        let prev = self.rd_hist & 1 != 0;
        self.rd_hist = 0;
        if prev {
            if rise {
                self.rd_hist = 4;
            }
        } else if rise {
            self.irq_line = true;
        }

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
        if self.sdr_irq != 0 {
            if self.sdr_irq & 0x0f == 1 {
                self.sdr_irq = 0;
                set |= 8;
            } else if uf_a && self.sdr_irq & 0x10 != 0 {
                self.sdr_irq = 4;
            } else {
                self.sdr_irq -= 1;
            }
        }
        if uf_a {
            set |= 1;
            if self.ta.cr & 0x40 != 0 && self.tx_step() { self.sdr_irq = 0x14; }
        }
        if uf_b {
            set |= 2;
            if prev {
                // Timer B bug: an ICR read in the cycle before the underflow lets the flag
                // raise IR, but the flag itself is cleared one cycle later.
                self.rd_hist |= 2;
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
                if self.tod_div == per {
                    self.tod_div = 0;
                    if self.tod_tenth() { set |= 4; }
                } else if self.tod_div >= 6 {
                    // 50 Hz selected after the divider passed 5: it wraps (CIA/tod/hzsync6)
                    self.tod_div = 0;
                }
            }
        }

        self.icr_data |= set;
    }

    /// One serial output step: CNT low with the next bit on SP, then CNT high on the following
    /// timer A underflow. Returns true when a byte is complete (8th rising CNT edge).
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
        if t[0] != 9 {
            t[0] = (t[0] + 1) & 0x0f;
        } else {
            t[0] = 0;
            if let Some(s) = sexa_inc(t[1]) {
                t[1] = s;
            } else {
                t[1] = 0;
                if let Some(m) = sexa_inc(t[2]) {
                    t[2] = m;
                } else {
                    t[2] = 0;
                    let pm = t[3] & 0x80;
                    t[3] = match t[3] & 0x1f {
                        0x12 => 0x01 | pm,
                        0x11 => 0x12 | (pm ^ 0x80),
                        0x09 => 0x10 | pm,
                        h => (h & 0x10) | ((h + 1) & 0x0f) | pm,
                    };
                }
            }
        }
        self.alarm_edge()
    }

    /// The alarm comparator is edge triggered: true when time == alarm becomes true
    /// (CIA/tod/4tod, 5tod, 6tod: no new alarm while the time stays equal).
    fn alarm_edge(&mut self) -> bool {
        let eq = self.tod == self.alarm;
        let edge = eq && !self.alarm_eq;
        self.alarm_eq = eq;
        edge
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
                let held = if self.rd_hist & 4 != 0 { 0x80 } else { 0 };
                (self.icr_data & 0x1f) | b7 | held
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
                self.icr_shadow = self.icr_data;
                self.icr_data = 0;
                self.irq_line = false;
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
                if self.ta.cr & 0x40 != 0 {
                    self.tx_buf = true;
                    // an idle shift register takes the byte at once and puts out the first bit
                    if self.tx_cnt == 0 { self.tx_step(); }
                }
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
        } else {
            self.tod[i] = v;
            if i == 3 {
                self.tod_stop = true;
            } else if i == 0 && self.tod_stop {
                // the divider restarts only with the clock (CIA/tod/hzsync0/1/3)
                self.tod_stop = false;
                self.tod_div = 0;
            }
        }
        // the alarm comparator also sees written values (CIA/tod/alarm-cond, alarm-cond2)
        if self.alarm_edge() { self.icr_data |= 4; }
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

    // Expectations below come from hardware-derived test programs (VICE testprogs:
    // CIA/timerbasics, Lorenz cia1ta/cia1tb/imr, CIA/reload0, CIA/cia-timer).

    #[test]
    fn start_delay_first_decrement_three_cycles_after_write() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 10); // hi write while stopped: load in the 2nd and 3rd tick
        ticks(&mut c, 2);
        assert_eq!(cnt_a(&c), 10);
        w(&mut c, CRA, 1); // cycle N
        let seq: Vec<u16> = (0..4).map(|_| { c.tick(); cnt_a(&c) }).collect();
        assert_eq!(seq, vec![10, 10, 9, 8]); // N+1 .. N+4
    }

    #[test]
    fn continuous_counter_never_shows_zero_period_latch_plus_one() {
        // timerbasics: ... 2 1 L L L-1 ...
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        ticks(&mut c, 2);
        w(&mut c, CRA, 1); // N
        let mut vals = vec![];
        let mut flags = vec![];
        for k in 1..=13 {
            c.tick();
            vals.push(cnt_a(&c));
            if pk(&c, ICR) & 1 != 0 {
                flags.push(k);
                c.read(ICR, 0, 0);
            }
        }
        assert_eq!(vals, vec![3, 3, 2, 1, 3, 3, 2, 1, 3, 3, 2, 1, 3]);
        assert_eq!(flags, vec![5, 9, 13]);
    }

    #[test]
    fn stop_lets_two_more_decrements_through_and_can_leave_zero() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        ticks(&mut c, 2);
        w(&mut c, CRA, 1); // N
        ticks(&mut c, 3); // N+3: 2
        assert_eq!(cnt_a(&c), 2);
        c.write(CRA, 0); // M = N+3
        c.tick(); // M+1: 1
        c.tick(); // M+2: 0, no further count pending -> no underflow (Lorenz cia1ta x100)
        assert_eq!(cnt_a(&c), 0);
        ticks(&mut c, 5);
        assert_eq!(cnt_a(&c), 0);
        assert_eq!(pk(&c, ICR), 0);
        // restarting a zero counter underflows as soon as the count reaches the pipeline
        c.write(4, 5); // latch low only: no load
        w(&mut c, CRA, 1); // N'
        c.tick(); // N'+1
        assert_eq!(pk(&c, ICR), 0);
        c.tick(); // N'+2: underflow, reload
        assert_eq!((cnt_a(&c), pk(&c, ICR)), (5, 1));
        c.tick(); // N'+3: second load cycle
        assert_eq!(cnt_a(&c), 5);
        c.tick();
        assert_eq!(cnt_a(&c), 4);
    }

    #[test]
    fn one_shot_stops_after_underflow() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        ticks(&mut c, 2);
        w(&mut c, CRA, 0x09); // N, one-shot + start
        ticks(&mut c, 4); // N+4: 1
        assert_eq!((cnt_a(&c), pk(&c, ICR)), (1, 0));
        c.tick(); // N+5: underflow, reload, START cleared
        assert_eq!((cnt_a(&c), pk(&c, ICR), pk(&c, CRA)), (3, 1, 0x08));
        c.read(ICR, 0, 0);
        ticks(&mut c, 20);
        assert_eq!((cnt_a(&c), pk(&c, ICR)), (3, 0));
    }

    #[test]
    fn one_shot_bit_set_acts_at_once_cleared_one_cycle_late() {
        // Lorenz cia1ta tests $0B and $19: mode written in the cycle before the underflow.
        for (first, second, stopped) in [(0x01u8, 0x09u8, true), (0x09, 0x01, true)] {
            let mut c = Cia::new();
            set_latch_a(&mut c, 3);
            ticks(&mut c, 2);
            w(&mut c, CRA, first); // N, underflow at N+5
            ticks(&mut c, 3);
            w(&mut c, CRA, second); // N+4
            c.tick(); // N+5
            assert_eq!(pk(&c, ICR), 1);
            assert_eq!(pk(&c, CRA) & 1 == 0, stopped, "{first:02x}->{second:02x}");
        }
        // cleared two cycles before: continuous
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        ticks(&mut c, 2);
        w(&mut c, CRA, 0x09);
        ticks(&mut c, 2);
        w(&mut c, CRA, 0x01); // N+3
        ticks(&mut c, 2); // N+5
        assert_eq!((pk(&c, ICR), pk(&c, CRA)), (1, 0x01));
    }

    #[test]
    fn force_load_takes_two_cycles_and_still_sees_underflow() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 100);
        ticks(&mut c, 2);
        w(&mut c, CRA, 1);
        ticks(&mut c, 10);
        w(&mut c, 4, 50);
        w(&mut c, 5, 0); // running: no load
        let before = cnt_a(&c);
        w(&mut c, CRA, 0x11); // M, force load + start
        c.tick(); // M+1: still counting
        assert_eq!(cnt_a(&c), before - 2);
        c.tick(); // M+2: load
        assert_eq!(cnt_a(&c), 50);
        c.tick(); // M+3: load again
        assert_eq!(cnt_a(&c), 50);
        c.tick();
        assert_eq!(cnt_a(&c), 49);
        assert_eq!(pk(&c, CRA), 0x01); // strobe bit not stored

        // a counter reaching zero in the force load cycle still underflows (Lorenz cia1ta $0D)
        let mut c = Cia::new();
        set_latch_a(&mut c, 4);
        ticks(&mut c, 2);
        w(&mut c, CRA, 1); // N: 1 at N+5, underflow at N+6
        ticks(&mut c, 3);
        w(&mut c, CRA, 0x11); // N+4: load at N+6
        ticks(&mut c, 2);
        assert_eq!((cnt_a(&c), pk(&c, ICR)), (4, 1));
    }

    #[test]
    fn latch_zero_reloads_every_second_cycle_and_picks_up_new_latch() {
        // CIA/reload0: latch written while a zero latch keeps underflowing.
        let mut c = Cia::new();
        set_latch_a(&mut c, 0);
        ticks(&mut c, 2);
        w(&mut c, CRA, 0x11); // S: force load 0, start
        let mut uf = vec![];
        for k in 1..=8 {
            c.tick();
            if pk(&c, ICR) & 1 != 0 {
                uf.push(k);
                c.read(ICR, 0, 0);
            }
            if k == 8 {
                c.write(4, 0x14); // S+8
            }
        }
        assert_eq!(uf, vec![2, 4, 6, 8]);
        w(&mut c, 7, 0); // filler
        ticks(&mut c, 3); // S+12
        c.write(CRA, 0); // stop at S+12
        ticks(&mut c, 4); // S+16
        assert_eq!(cnt_a(&c), 0x0f);
    }

    #[test]
    fn latch_write_while_stopped_loads_counter_only_on_high() {
        let mut c = Cia::new();
        w(&mut c, 4, 0x34);
        ticks(&mut c, 3);
        assert_eq!(cnt_a(&c), 0); // low byte alone does not load
        w(&mut c, 5, 0x12);
        ticks(&mut c, 2);
        assert_eq!(cnt_a(&c), 0x1234);
        w(&mut c, CRA, 1);
        ticks(&mut c, 4); // N+1 .. N+4 -> two decrements
        assert_eq!(cnt_a(&c), 0x1232);
        w(&mut c, 5, 0x55); // running: high write does not load
        ticks(&mut c, 3);
        assert_eq!(cnt_a(&c), 0x122e);
    }

    #[test]
    fn timer_b_cascade_counts_a_underflows_two_cycles_later() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 2); // period 3
        set_latch_b(&mut c, 5);
        ticks(&mut c, 2);
        w(&mut c, CRB, 0x41); // B start, count A underflows
        w(&mut c, CRA, 0x01); // N
        // A: 2 2 1 uf(N+4) 2 1 uf(N+7) ...; B decrements two ticks after each A underflow.
        let mut a_uf = vec![];
        let mut b_dec = vec![];
        let mut last_b = cnt_b(&c);
        for k in 1..=30 {
            c.tick();
            if pk(&c, ICR) & 1 != 0 {
                a_uf.push(k);
            }
            if cnt_b(&c) != last_b {
                b_dec.push((k, cnt_b(&c)));
                last_b = cnt_b(&c);
            }
            if pk(&c, ICR) & 3 != 0 {
                c.read(ICR, 0, 0);
            }
        }
        assert_eq!(&a_uf[..4], &[4, 7, 10, 13]);
        assert_eq!(&b_dec[..4], &[(6, 4), (9, 3), (12, 2), (15, 1)]);
    }

    #[test]
    fn cnt_mode_counts_rising_edges_and_mode3_gates_with_cnt() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, CRA, 0x21);
        ticks(&mut c, 20);
        assert_eq!(cnt_a(&c), 3); // CNT pulled high, no edges
        c.set_cnt(false);
        ticks(&mut c, 3);
        assert_eq!(cnt_a(&c), 3); // falling edge ignored
        c.set_cnt(true);
        c.tick(); // edge sampled
        c.tick();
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

    /// Timer A (latch 3) started at N underflows in tick N+5.
    fn a_setup(mask: u8) -> Cia {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, ICR, mask);
        w(&mut c, CRA, 1); // N
        c
    }

    #[test]
    fn irq_line_one_cycle_after_flag_and_read_clears() {
        let mut c = a_setup(0x81);
        ticks(&mut c, 4); // N+4
        assert!(!c.irq());
        c.tick(); // N+5 flag, bit 7 and line one cycle later
        assert_eq!(pk(&c, ICR), 0x01);
        assert!(!c.irq());
        c.tick(); // N+6
        assert!(c.irq());
        assert_eq!(c.read(ICR, 0, 0), 0x81);
        assert!(!c.irq());
        assert_eq!(pk(&c, ICR), 0);
        c.tick();
        assert!(!c.irq());

        // timerbasics/test.s: a read in the cycle of the flag returns $01 and no IRQ follows
        let mut c = a_setup(0x81);
        ticks(&mut c, 5);
        assert_eq!(c.read(ICR, 0, 0), 0x01);
        ticks(&mut c, 3);
        assert!(!c.irq());
        assert_eq!(pk(&c, ICR), 0);
    }

    #[test]
    fn mask_write_acts_two_cycles_later_and_does_not_clear_ir() {
        // Lorenz imr
        let mut c = a_setup(0x7f);
        ticks(&mut c, 5);
        assert_eq!(pk(&c, ICR), 1);
        w(&mut c, ICR, 0x81); // M
        c.tick(); // M+1
        assert!(!c.irq());
        c.tick(); // M+2
        assert!(c.irq());
        w(&mut c, ICR, 0x01); // clearing the mask keeps IR until ICR is read
        ticks(&mut c, 3);
        assert!(c.irq());
        assert_eq!(c.read(ICR, 0, 0), 0x81);
        assert!(!c.irq());
    }

    #[test]
    fn mask_clear_stops_timer_a_at_once_but_timer_b_one_cycle_late() {
        // CIA/dd0dtest test 11: mask cleared in the cycle the TA flag appears -> no IRQ
        let mut c = a_setup(0x81);
        ticks(&mut c, 5); // N+5: flag
        assert_eq!(pk(&c, ICR), 0x01);
        c.write(ICR, 0x01);
        ticks(&mut c, 3);
        assert_eq!(pk(&c, ICR), 0x01);
        assert!(!c.irq());
        // interrupts/cia-int-nmi: the same for TB -> the IRQ still comes
        let mut c = b_setup();
        ticks(&mut c, 5); // N+5: flag
        assert_eq!(pk(&c, ICR), 0x02);
        c.write(ICR, 0x02);
        c.tick();
        assert!(c.irq());
        assert_eq!(pk(&c, ICR), 0x82);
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
    fn timer_b_bug_read_before_underflow_leaves_ir_without_flag() {
        // control: no read -> flag at N+5, line at N+6
        let mut c = b_setup();
        ticks(&mut c, 5);
        assert_eq!(pk(&c, ICR), 0x02);
        c.tick();
        assert!(c.irq());
        assert_eq!(pk(&c, ICR), 0x82);

        // CIA/cia-timer (old CIA): read in cycle N+4 -> IRQ follows, but ICR reads $80
        let mut c = b_setup();
        ticks(&mut c, 4);
        c.read(ICR, 0, 0);
        c.tick(); // N+5
        c.tick(); // N+6
        assert!(c.irq());
        assert_eq!(c.read(ICR, 0, 0), 0x80);

        // timer A is not affected
        let mut c = a_setup(0x81);
        ticks(&mut c, 4);
        c.read(ICR, 0, 0);
        ticks(&mut c, 2);
        assert!(c.irq());
        assert_eq!(c.read(ICR, 0, 0), 0x81);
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

    /// One tenth at 50 Hz input (5 pulses at 50 Hz = 98525 ticks).
    const TENTH: u32 = 98_525;

    #[test]
    fn tod_stopped_after_reset_until_tenths_write() {
        // CIA/tod/powerup
        let mut c = Cia::new();
        ticks(&mut c, 3 * TENTH);
        assert_eq!((pk(&c, 11), pk(&c, 10), pk(&c, 9), pk(&c, 8)), (0x01, 0, 0, 0));
        c.write(8, 0);
        ticks(&mut c, TENTH);
        assert_eq!(pk(&c, 8), 1);
    }

    #[test]
    fn tod_digits_count_binary_and_carry_by_value() {
        // CIA/tod/fix-tsec, fix-sec, fix-min, fix-hour: (register, written, next)
        let cases = [
            (8, 0x0a, 0x0b), (8, 0x0f, 0x00),
            (9, 0x0f, 0x00), (9, 0x69, 0x70), (9, 0x79, 0x00), (9, 0x7f, 0x70),
            (10, 0x5f, 0x50), (10, 0x09, 0x10),
            (11, 0x09, 0x10), (11, 0x19, 0x1a), (11, 0x1f, 0x10), (11, 0x11, 0x92), (11, 0x00, 0x01),
        ];
        for (reg, val, next) in cases {
            let mut c = Cia::new();
            c.set_tod_hz(60);
            c.write(CRA, 0x00);
            // all lower registers at their carry value so that one tenth reaches `reg`
            let mut t = [0x09u8, 0x59, 0x59, 0x01];
            t[reg as usize - 8] = val;
            set_tod(&mut c, t[3], t[2], t[1], t[0]);
            ticks(&mut c, TENTH);
            assert_eq!(pk(&c, reg), next, "reg {reg} value {val:02x}");
        }
    }

    #[test]
    fn tod_divider_reset_only_when_clock_starts() {
        // CIA/tod/hzsync0/1: a tenths write to the running clock keeps the divider phase
        let mut c = Cia::new();
        c.set_tod_hz(50);
        c.write(CRA, 0x80);
        set_tod(&mut c, 0, 0, 0, 0);
        ticks(&mut c, 3 * 19_705); // 3 pulses
        c.write(8, 0);
        ticks(&mut c, 2 * 19_705 + 10);
        assert_eq!(pk(&c, 8), 1);
        // stopping and starting again resets it
        c.write(11, 0);
        ticks(&mut c, 3 * 19_705);
        c.write(8, 0);
        ticks(&mut c, 2 * 19_705 + 10);
        assert_eq!(pk(&c, 8), 0);
    }

    #[test]
    fn tod_divider_wraps_after_six_when_switched_to_50hz() {
        // CIA/tod/hzsync6: 5 pulses at 60 Hz, then 50 Hz: the tenth comes at pulse 11
        let mut c = Cia::new();
        c.set_tod_hz(50);
        set_tod(&mut c, 0, 0, 0, 0);
        ticks(&mut c, 5 * 19_705 + 10);
        c.write(CRA, 0x80);
        ticks(&mut c, 5 * 19_705);
        assert_eq!(pk(&c, 8), 0);
        ticks(&mut c, 19_705);
        assert_eq!(pk(&c, 8), 1);
    }

    #[test]
    fn tod_alarm_edge_triggered_also_on_writes() {
        // CIA/tod/alarm-cond, 4tod/5tod/6tod: setting time == alarm raises the flag once
        let mut c = Cia::new();
        set_tod(&mut c, 0x01, 0, 0, 0);
        assert_eq!(pk(&c, ICR) & 4, 0);
        c.write(11, 0x00); // 00:00:00.0 == alarm
        assert_eq!(c.read(ICR, 0, 0) & 4, 4);
        set_tod(&mut c, 0, 0, 0, 0); // stays equal: no new flag
        assert_eq!(pk(&c, ICR) & 4, 0);
        // alarm written equal to the time (alarm-cond2)
        c.write(8, 0);
        ticks(&mut c, 2 * TENTH);
        c.write(CRB, 0x80);
        c.write(8, 2);
        assert_eq!(pk(&c, ICR) & 4, 4);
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
        // CIA/shiftregister cia-sdr-init/-delay/-load, cia-sdr-icr (first screen)
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, CRA, 0x41); // N: start, serial output; A underflows at N+5+4j
        w(&mut c, 12, 0xa5); // N+1: idle -> CNT low and bit 7 on SP at once
        assert!(!c.cnt_out());
        let mut sp_at_fall = vec![c.sp_out()];
        let mut flag_at = vec![];
        for k in 2..=140 {
            c.tick();
            if k >= 5 && (k - 5) % 4 == 0 {
                let n = (k - 5) / 4 + 1; // underflow number
                if n <= 15 {
                    assert_eq!(c.cnt_out(), n % 2 == 1);
                    if n % 2 == 0 { sp_at_fall.push(c.sp_out()); }
                }
            }
            if pk(&c, ICR) & 8 != 0 {
                flag_at.push(k);
                c.read(ICR, 0, 0);
            }
            if k == 70 { c.write(12, 0x80); } // written while idle: starts at once
        }
        assert_eq!(sp_at_fall, vec![true, false, true, false, false, true, false, true]);
        // 15th underflow (8th rising CNT edge) at N+61, flag 4 cycles later
        // second byte from N+70: 15th underflow after it at N+129
        assert_eq!(flag_at, vec![65, 133]);
    }

    #[test]
    fn sdr_flag_waits_for_an_underflow_within_the_four_cycles() {
        // cia-sdr-icr reference model: latch 1 -> 6, latch 2 -> 7 cycles after the 15th underflow
        for (latch, first_uf, delay) in [(1u16, 3u32, 6u32), (2, 4, 7), (3, 5, 4)] {
            let mut c = Cia::new();
            set_latch_a(&mut c, latch);
            w(&mut c, CRA, 0x41); // N
            w(&mut c, 12, 0x55);
            let mut k = 1;
            let flag = loop {
                c.tick();
                k += 1;
                if pk(&c, ICR) & 8 != 0 { break k; }
                assert!(k < 200);
            };
            let uf15 = first_uf + 14 * (latch as u32 + 1);
            assert_eq!(flag, uf15 + delay, "latch {latch}");
        }
    }

    #[test]
    fn sdr_output_continues_if_buffer_refilled() {
        let mut c = Cia::new();
        set_latch_a(&mut c, 3);
        w(&mut c, CRA, 0x41);
        w(&mut c, 12, 0xff);
        let mut flag_at = vec![];
        for k in 2..=140 {
            c.tick();
            if k == 10 { c.write(12, 0x00); } // queued during transmission
            if pk(&c, ICR) & 8 != 0 {
                flag_at.push(k);
                c.read(ICR, 0, 0);
            }
        }
        // byte 1 ends with the 15th underflow at N+61; byte 2 starts at the next one (N+65)
        // and ends 15 underflows later (N+125)
        assert_eq!(flag_at, vec![65, 129]);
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
        c.tick();
        assert_eq!(c.peek(ICR, 0, 0), 0x10); // bit 7 follows the mask write two cycles later
        c.tick();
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
