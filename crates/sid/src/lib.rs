//! c64-sid: MOS 6581 / 8580 sound chip, one `tick()` per system clock (985248 Hz).
//!
//! Signal path per tick: 3 oscillators + envelopes -> routing -> state-variable filter ->
//! volume -> (every 8th tick) 96-tap windowed-sinc decimator (-> 123156 Hz) -> external RC
//! stage (LP ~16 kHz, HP ~16 Hz) -> 128-tap, 128-phase Kaiser polyphase resampler -> output rate.
//!
//! Approximations (not transistor-level): combined waveforms are a bit-neighbour formula,
//! the filter curves are fitted functions, the 6581 distortion is a soft saturation of the
//! integrator states, floating-bus/waveform decay is a simple time-out.

use c64_common::{impl_snap, SnapError, Snap, Snapper};

pub const CLOCK_HZ: f64 = 985_248.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SidModel {
    Mos6581,
    Mos8580,
}

/// Envelope rate counter periods (cycles per envelope event) for rates 0..15.
const RATE_PERIOD: [u16; 16] = [
    9, 32, 63, 95, 149, 220, 267, 313, 392, 977, 1954, 3126, 3907, 11720, 19532, 31251,
];

/// Cycles between accumulator bit 19 rising and the noise register shifting.
const NOISE_DELAY: u32 = 2;

/// Cycles the test bit must be held before the noise register is fully reset to ones.
const TEST_RESET_CYCLES: u32 = 1 << 16;

/// Cycles between a gate write and the envelope generator reacting.
const ENV_GATE_DELAY: u8 = 4;

/// Cycles the ENV3 readout lags the envelope counter.
const ENV_READ_DELAY: usize = 0;

const NA: usize = 96; // stage A taps (at 985 kHz)
const DEC: u8 = 8; // stage A decimation
const NB: usize = 128; // stage B taps (at 123 kHz)
const PH: usize = 128; // stage B phases
const ONE: i64 = 1 << 32;
const FA: f64 = CLOCK_HZ / DEC as f64; // 123156 Hz
const VSCALE: f32 = 1.0 / (2048.0 * 255.0) / 3.0;

/// Register bits that drive waveform output bits 7..0 (LSB first): 0, 2, 5, 9, 11, 14, 18, 20.
#[inline]
fn noise_bits(s: u32) -> u32 {
    (s & 1)
        | ((s >> 1) & 0x02)
        | ((s >> 3) & 0x04)
        | ((s >> 6) & 0x08)
        | ((s >> 7) & 0x10)
        | ((s >> 9) & 0x20)
        | ((s >> 12) & 0x40)
        | ((s >> 13) & 0x80)
}

/// Register bit mask for a set of output bits (inverse of `noise_bits`).
#[inline]
fn noise_unbits(o: u32) -> u32 {
    (o & 1)
        | ((o & 0x02) << 1)
        | ((o & 0x04) << 3)
        | ((o & 0x08) << 6)
        | ((o & 0x10) << 7)
        | ((o & 0x20) << 9)
        | ((o & 0x40) << 12)
        | ((o & 0x80) << 13)
}

#[inline]
fn noise_next(s: u32) -> u32 {
    ((s << 1) & 0x7f_ffff) | (((s >> 22) ^ (s >> 17)) & 1)
}

#[derive(Clone, Default)]
struct Voice {
    acc: u32,
    shift: u32,
    freq: u16,
    pw: u16,
    ctrl: u8,
    ad: u8,
    sr: u8,
    env: u8,
    state: u8, // 0 attack, 1 decay/sustain, 2 release
    rate_counter: u16,
    rate_period: u16,
    exp_counter: u8,
    exp_period: u8,
    hold_zero: bool,
    wave: u16,
    hold: u16,
    hold_stamp: u64,
    msb_pull: bool,
    acc_prev: u32,
    npipe: u8,
    test_cnt: u32,
    gate_cnt: u8,
    gate_val: bool,
    env_d: [u8; 3],
    fix_rate: u8,
}
impl_snap!(Voice {
    acc, shift, freq, pw, ctrl, ad, sr, env, state, rate_counter, rate_period, exp_counter,
    exp_period, hold_zero, wave, hold, hold_stamp, msb_pull, acc_prev, npipe, test_cnt, gate_cnt, gate_val, env_d, fix_rate
});

impl Voice {
    fn new() -> Voice {
        Voice {
            acc: 0x55_5555,
            acc_prev: 0x55_5555,
            shift: 0x7f_fffe,
            rate_period: RATE_PERIOD[0],
            exp_period: 1,
            hold_zero: true,
            state: 2,
            ..Voice::default()
        }
    }

    fn update_rate(&mut self) {
        let r = match self.state {
            0 => self.ad >> 4,
            1 => self.ad & 15,
            _ => self.sr & 15,
        };
        self.rate_period = RATE_PERIOD[r as usize];
    }

    fn write_ctrl(&mut self, val: u8) {
        let old = self.ctrl;
        self.ctrl = val;
        if (val ^ old) & 1 != 0 {
            // the gate takes effect inside the envelope generator a few cycles later
            self.gate_cnt = ENV_GATE_DELAY;
            self.gate_val = val & 1 != 0;
        }
        self.update_rate();
        if val & 8 != 0 && old & 8 == 0 {
            // test bit: accumulator cleared (held in tick)
            self.acc = 0;
            self.test_cnt = 0;
        } else if val & 8 == 0 && old & 8 != 0 {
            // releasing test clocks the noise register once; the test line forces the
            // OR with bit 22 high, so the input bit is NOT bit 17.
            self.shift = ((self.shift << 1) & 0x7f_ffff) | (!(self.shift >> 17) & 1);
        }
    }

    #[inline]
    fn env_tick(&mut self) {
        match self.fix_rate {
            2 => {
                // one cycle after the gate: rate select still points at the decay rate
                self.rate_period = RATE_PERIOD[(self.ad & 15) as usize];
                self.fix_rate = 1;
            }
            1 => {
                self.fix_rate = 0;
                self.update_rate();
            }
            _ => {}
        }
        if self.gate_cnt != 0 {
            self.gate_cnt -= 1;
            if self.gate_cnt == 0 {
                if self.gate_val {
                    self.state = 0;
                    self.hold_zero = false;
                    self.update_rate();
                    self.fix_rate = 2;
                } else {
                    self.state = 2;
                    self.update_rate();
                }
            }
        }
        self.rate_counter += 1;
        if self.rate_counter & 0x8000 != 0 {
            // 15-bit LFSR counter has 2^15-1 states: wrap skips state 0. This wrap is
            // what produces the ADSR delay bug when the period drops below the counter.
            self.rate_counter = 1;
        }
        if self.rate_counter != self.rate_period {
            return;
        }
        self.rate_counter = 0;
        let go = if self.state == 0 {
            true
        } else {
            self.exp_counter += 1;
            self.exp_counter == self.exp_period
        };
        if !go {
            return;
        }
        self.exp_counter = 0;
        if self.hold_zero {
            return;
        }
        match self.state {
            0 => {
                self.env = self.env.wrapping_add(1);
                if self.env == 0xff {
                    self.state = 1;
                    self.update_rate();
                }
            }
            1 => {
                if self.env != (self.sr >> 4) * 17 {
                    self.env = self.env.wrapping_sub(1);
                }
            }
            _ => {
                self.env = self.env.wrapping_sub(1);
            }
        }
        match self.env {
            0xff => self.exp_period = 1,
            0x5d => self.exp_period = 2,
            0x36 => self.exp_period = 4,
            0x1a => self.exp_period = 8,
            0x0e => self.exp_period = 16,
            0x06 => self.exp_period = 30,
            0x00 => {
                self.exp_period = 1;
                self.hold_zero = true;
            }
            _ => {}
        }
    }

    /// 12-bit waveform output. `ring` = MSB of the ring-mod source accumulator.
    #[inline]
    fn wave_out(&mut self, ring: bool, m8580: bool, cycle: u64, ttl: u64) -> u16 {
        let sel = self.ctrl >> 4;
        if sel == 0 {
            // floating DAC input: keeps the last value, decays to 0
            if cycle.wrapping_sub(self.hold_stamp) > ttl {
                self.hold = 0;
            }
            return self.hold;
        }
        // 8580: waveform selector sees the accumulator one cycle late.
        let acc = if m8580 { self.acc_prev } else { self.acc };
        let mut out: u16 = 0xfff;
        if sel & 1 != 0 {
            let msb = (acc & 0x80_0000 != 0) ^ (self.ctrl & 4 != 0 && !ring);
            let t = ((acc >> 11) & 0xfff) as u16;
            out &= if msb { t ^ 0xfff } else { t };
        }
        if sel & 2 != 0 {
            out &= (acc >> 12) as u16;
        }
        if sel & 4 != 0 {
            if self.ctrl & 8 == 0 && ((self.acc_prev >> 12) as u16) < self.pw {
                out = 0;
            }
        }
        if sel & 8 != 0 {
            let s = self.shift;
            let n = noise_bits(s);
            out &= (n as u16) << 4;
            if sel != 8 {
                // write-back: bits pulled low by the combined waveform clear the register bits
                let keep = n & ((out >> 4) as u32 & 0xff);
                let gone = n & !keep;
                self.shift &= !noise_unbits(gone);
            }
        }
        if sel & (sel - 1) != 0 {
            out = combined(out, m8580);
        }
        // 6581: a combined waveform with sawtooth that pulls output bit 11 low also drags the
        // accumulator MSB low (zero enters the adder MSB on the next cycle).
        self.msb_pull = !m8580 && sel & 2 != 0 && sel != 2 && out & 0x800 == 0;
        self.hold = out;
        self.hold_stamp = cycle;
        out
    }
}

/// Compact model of combined waveforms: the DAC bits are the AND of the selected waveforms,
/// then bits lacking a set neighbour are pulled down (strong on the 6581, only the isolated
/// lone bits on the 8580, whose combined waveforms are fuller).
#[inline]
fn combined(and: u16, m8580: bool) -> u16 {
    let nb = (and << 1) | (and >> 1);
    if m8580 {
        // 8580: combined waveforms are close to the plain AND
        and & 0xfff
    } else {
        and & nb & 0xfff
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..60 {
        term *= q / (k as f64 * k as f64);
        sum += term;
        if term < 1e-14 * sum {
            break;
        }
    }
    sum
}

fn kaiser(wn: f64, beta: f64, i0b: f64) -> f64 {
    if wn.abs() >= 1.0 {
        0.0
    } else {
        bessel_i0(beta * (1.0 - wn * wn).sqrt()) / i0b
    }
}

fn sinc2(fc: f64, x: f64) -> f64 {
    if x.abs() < 1e-12 {
        2.0 * fc
    } else {
        (2.0 * std::f64::consts::PI * fc * x).sin() / (std::f64::consts::PI * x)
    }
}

fn build_a() -> Vec<f32> {
    let beta = 5.5;
    let i0b = bessel_i0(beta);
    let c = (NA as f64 - 1.0) / 2.0;
    let mut t: Vec<f64> = (0..NA)
        .map(|i| {
            let x = i as f64 - c;
            sinc2(0.5 / DEC as f64, x) * kaiser(x / (c + 0.5), beta, i0b)
        })
        .collect();
    let sum: f64 = t.iter().sum();
    t.iter_mut().for_each(|v| *v /= sum);
    t.iter().map(|&v| v as f32).collect()
}

fn build_b(rate: f64) -> Vec<f32> {
    let beta = 7.5;
    let i0b = bessel_i0(beta);
    let fc = 0.5 * rate / FA;
    let c = (NB / 2) as f64;
    let mut tab = vec![0f32; (PH + 1) * NB];
    for p in 0..=PH {
        let d = p as f64 / PH as f64;
        let mut row = [0f64; NB];
        for (i, r) in row.iter_mut().enumerate() {
            let j = (NB - 1 - i) as f64;
            let x = j - c + d;
            *r = sinc2(fc, x) * kaiser(x / c, beta, i0b);
        }
        let sum: f64 = row.iter().sum();
        for i in 0..NB {
            tab[p * NB + i] = (row[i] / sum) as f32;
        }
    }
    tab
}

#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    for (x, y) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7]))
}

/// Filter cutoff in Hz for an 11-bit register value.
pub fn cutoff_hz(model: SidModel, fc: u16) -> f32 {
    let x = (fc & 0x7ff) as f32 / 2047.0;
    match model {
        SidModel::Mos8580 => 30.0 + 11970.0 * x,
        // convex, flat low end, strongly non-linear
        SidModel::Mos6581 => 180.0 + 6000.0 * x + 5000.0 * x * x * x,
    }
}

#[inline]
fn sat(x: f32) -> f32 {
    let c = x.max(-2.0).min(2.0);
    c * (1.0 - 0.08 * c * c)
}

pub struct Sid {
    model: SidModel,
    rate: f64,
    v: [Voice; 3],
    fc: u16,
    res: u8,
    filt: u8,
    mode_vol: u8,
    paddle_x: u8,
    paddle_y: u8,
    bus: u8,
    bus_stamp: u64,
    cycle: u64,
    f_bp: f32,
    f_lp: f32,
    // resampler state
    a_hist: [f32; 2 * NA],
    a_pos: usize,
    a_cnt: u8,
    ext_lp: f32,
    ext_hp: f32,
    b_hist: [f32; 2 * NB],
    b_pos: usize,
    b_d: i64,
    // derived, not saved
    m8580: bool,
    fw: f32,
    fq: f32,
    dc: f32,
    wave_ttl: u64,
    bus_ttl: u64,
    ext_a: f32,
    ext_b: f32,
    a_coef: Vec<f32>,
    b_tab: Vec<f32>,
    b_step: i64,
    out: Vec<f32>,
    cap: usize,
}

impl Sid {
    pub fn new(model: SidModel, sample_rate: f64) -> Self {
        let mut s = Sid {
            model,
            rate: 44100.0,
            v: [Voice::new(), Voice::new(), Voice::new()],
            fc: 0,
            res: 0,
            filt: 0,
            mode_vol: 0,
            paddle_x: 0,
            paddle_y: 0,
            bus: 0,
            bus_stamp: 0,
            cycle: 0,
            f_bp: 0.0,
            f_lp: 0.0,
            a_hist: [0.0; 2 * NA],
            a_pos: 0,
            a_cnt: 0,
            ext_lp: 0.0,
            ext_hp: 0.0,
            b_hist: [0.0; 2 * NB],
            b_pos: 0,
            b_d: ONE,
            m8580: false,
            fw: 0.0,
            fq: 1.0,
            dc: 0.0,
            wave_ttl: 0,
            bus_ttl: 0,
            ext_a: 0.0,
            ext_b: 0.0,
            a_coef: build_a(),
            b_tab: Vec::new(),
            b_step: ONE,
            out: Vec::new(),
            cap: 0,
        };
        s.apply_rate(sample_rate);
        s.apply_model();
        s
    }

    pub fn reset(&mut self) {
        // Reset leaves oscillator phase and noise register untouched (only power-up sets them).
        let keep: Vec<(u32, u32)> = self.v.iter().map(|v| (v.acc, v.shift)).collect();
        self.v = [Voice::new(), Voice::new(), Voice::new()];
        for (v, k) in self.v.iter_mut().zip(keep) {
            v.acc = k.0;
            v.acc_prev = k.0;
            v.shift = k.1;
        }
        self.fc = 0;
        self.res = 0;
        self.filt = 0;
        self.mode_vol = 0;
        self.bus = 0;
        self.bus_stamp = 0;
        self.cycle = 0;
        self.f_bp = 0.0;
        self.f_lp = 0.0;
        self.a_hist = [0.0; 2 * NA];
        self.a_pos = 0;
        self.a_cnt = 0;
        self.ext_lp = 0.0;
        self.ext_hp = 0.0;
        self.b_hist = [0.0; 2 * NB];
        self.b_pos = 0;
        self.b_d = ONE;
        self.out.clear();
        self.update_filter();
    }

    pub fn set_model(&mut self, m: SidModel) {
        self.model = m;
        self.apply_model();
    }

    pub fn set_sample_rate(&mut self, hz: f64) {
        self.apply_rate(hz);
    }

    fn apply_rate(&mut self, hz: f64) {
        let hz = if hz.is_finite() { hz.max(8000.0).min(110_000.0) } else { 44100.0 };
        if hz != self.rate || self.b_tab.is_empty() {
            self.rate = hz;
            self.b_tab = build_b(hz);
            self.b_step = ((FA / hz) * ONE as f64).round() as i64;
            self.ext_a = (1.0 - (-2.0 * std::f64::consts::PI * 16000.0 / FA).exp()) as f32;
            self.ext_b = (1.0 - (-2.0 * std::f64::consts::PI * 16.0 / FA).exp()) as f32;
        }
        self.cap = hz as usize + 64;
        if self.out.len() > self.cap {
            let n = self.out.len() - self.cap;
            self.out.drain(0..n);
        }
        if self.out.capacity() < self.cap {
            self.out.reserve(self.cap - self.out.len());
        }
    }

    fn apply_model(&mut self) {
        self.m8580 = self.model == SidModel::Mos8580;
        if self.m8580 {
            self.dc = 0.03;
            self.wave_ttl = 2_000_000;
            self.bus_ttl = 0xa2000;
        } else {
            self.dc = 0.30;
            self.wave_ttl = 200_000;
            self.bus_ttl = 0x2000;
        }
        self.update_filter();
    }

    fn update_filter(&mut self) {
        let f = cutoff_hz(self.model, self.fc).min(16000.0);
        self.fw = (2.0 * std::f32::consts::PI * f) / CLOCK_HZ as f32;
        let (qmax, qmin) = if self.m8580 { (1.41, 0.55) } else { (1.41, 0.62) };
        self.fq = qmax - (qmax - qmin) * self.res as f32 / 15.0;
    }

    #[inline]
    pub fn tick(&mut self) {
        self.cycle = self.cycle.wrapping_add(1);
        let mut rise = [false; 3];
        for i in 0..3 {
            let v = &mut self.v[i];
            v.acc_prev = v.acc;
            let mut r19 = false;
            if v.ctrl & 8 != 0 {
                v.acc = 0;
                if v.test_cnt < TEST_RESET_CYCLES {
                    v.test_cnt += 1;
                }
            } else {
                if v.msb_pull {
                    v.acc &= 0x7f_ffff;
                    v.msb_pull = false;
                }
                let old = v.acc;
                let new = (old + v.freq as u32) & 0xff_ffff;
                v.acc = new;
                let up = new & !old;
                r19 = up & 0x8_0000 != 0;
                rise[i] = up & 0x80_0000 != 0;
            }
            v.npipe = (v.npipe << 1) | r19 as u8;
            if v.npipe & (1 << NOISE_DELAY) != 0 {
                v.shift = noise_next(v.shift);
            }
            v.npipe &= (1 << NOISE_DELAY) - 1;
            v.env_d = [v.env, v.env_d[0], v.env_d[1]];
            v.env_tick();
        }
        for i in 0..3 {
            if self.v[i].ctrl & 2 != 0 && rise[(i + 2) % 3] {
                self.v[i].acc = 0;
            }
        }
        let msb = [
            self.v[0].acc & 0x80_0000 != 0,
            self.v[1].acc & 0x80_0000 != 0,
            self.v[2].acc & 0x80_0000 != 0,
        ];
        let (cyc, m8580, ttl) = (self.cycle, self.m8580, self.wave_ttl);
        let mut fin = 0f32;
        let mut byp = 0f32;
        for i in 0..3 {
            let v = &mut self.v[i];
            let w = v.wave_out(msb[(i + 2) % 3], m8580, cyc, ttl);
            v.wave = w;
            if v.ctrl & 8 != 0 && v.test_cnt >= TEST_RESET_CYCLES {
                // test held long enough: the reset dominates write-back
                v.shift = 0x7f_ffff;
            }
            let s = (w as i32 - 2048) as f32 * v.env as f32 * VSCALE;
            if self.filt >> i & 1 != 0 {
                fin += s;
            } else if !(i == 2 && self.mode_vol & 0x80 != 0) {
                byp += s;
            }
        }
        // state-variable filter (Chamberlin), f32
        let w = self.fw;
        // 6581: mild soft saturation of the integrator inputs (no leak at small signal)
        let bp_in = if m8580 { self.f_bp } else { sat(self.f_bp) };
        let mut lp = self.f_lp + w * bp_in;
        let hp = fin - lp - self.fq * self.f_bp;
        let hp_in = if m8580 { hp } else { sat(hp) };
        let mut bp = self.f_bp + w * hp_in;
        lp = lp.max(-8.0).min(8.0);
        bp = bp.max(-8.0).min(8.0);
        self.f_lp = lp;
        self.f_bp = bp;
        let mode = self.mode_vol;
        let mut f = 0f32;
        if mode & 0x10 != 0 {
            f += lp;
        }
        if mode & 0x20 != 0 {
            f += bp;
        }
        if mode & 0x40 != 0 {
            f += hp;
        }
        let x = (byp + f + self.dc) * ((mode & 15) as f32 * (1.0 / 15.0));

        // stage A: decimate by 8
        let p = self.a_pos;
        self.a_hist[p] = x;
        self.a_hist[p + NA] = x;
        self.a_pos = if p + 1 == NA { 0 } else { p + 1 };
        self.a_cnt += 1;
        if self.a_cnt == DEC {
            self.a_cnt = 0;
            let y = dot(&self.a_hist[self.a_pos..self.a_pos + NA], &self.a_coef);
            self.ext_stage(y);
        }
    }

    fn ext_stage(&mut self, y: f32) {
        self.ext_lp += self.ext_a * (y - self.ext_lp);
        self.ext_hp += self.ext_b * (self.ext_lp - self.ext_hp);
        let o = self.ext_lp - self.ext_hp;
        // stage B: polyphase resampler
        let p = self.b_pos;
        self.b_hist[p] = o;
        self.b_hist[p + NB] = o;
        self.b_pos = if p + 1 == NB { 0 } else { p + 1 };
        self.b_d -= ONE;
        while self.b_d < ONE {
            let d = self.b_d.max(0) as u64;
            let ph = (d >> 25) as usize;
            let r = ((d >> 9) & 0xffff) as f32 * (1.0 / 65536.0);
            let h = &self.b_hist[self.b_pos..self.b_pos + NB];
            let t0 = &self.b_tab[ph * NB..(ph + 1) * NB];
            let t1 = &self.b_tab[(ph + 1) * NB..(ph + 2) * NB];
            let v = (1.0 - r) * dot(h, t0) + r * dot(h, t1);
            let v = if v.is_finite() { v.max(-1.0).min(1.0) } else { 0.0 };
            if self.out.len() >= self.cap {
                self.out.drain(0..self.cap / 4);
            }
            self.out.push(v);
            self.b_d += self.b_step;
        }
    }

    pub fn peek(&self, reg: u8) -> u8 {
        match reg & 0x1f {
            0x19 => self.paddle_x,
            0x1a => self.paddle_y,
            0x1b => (self.v[2].wave >> 4) as u8,
            0x1c => self.env3(),
            _ => {
                if self.cycle.wrapping_sub(self.bus_stamp) < self.bus_ttl {
                    self.bus
                } else {
                    0
                }
            }
        }
    }

    pub fn read(&mut self, reg: u8) -> u8 {
        let v = self.peek(reg);
        // a read drives the data bus too; write-only registers then return that value
        if matches!(reg & 0x1f, 0x19..=0x1c) {
            self.bus = v;
            self.bus_stamp = self.cycle;
        }
        v
    }

    pub fn write(&mut self, reg: u8, val: u8) {
        let reg = reg & 0x1f;
        self.bus = val;
        self.bus_stamp = self.cycle;
        match reg {
            0..=0x14 => {
                let v = &mut self.v[(reg / 7) as usize];
                match reg % 7 {
                    0 => v.freq = (v.freq & 0xff00) | val as u16,
                    1 => v.freq = (v.freq & 0x00ff) | (val as u16) << 8,
                    2 => v.pw = (v.pw & 0xf00) | val as u16,
                    3 => v.pw = (v.pw & 0x0ff) | ((val as u16 & 0xf) << 8),
                    4 => v.write_ctrl(val),
                    5 => {
                        v.ad = val;
                        v.update_rate();
                    }
                    _ => {
                        v.sr = val;
                        v.update_rate();
                    }
                }
            }
            0x15 => {
                self.fc = (self.fc & 0x7f8) | (val as u16 & 7);
                self.update_filter();
            }
            0x16 => {
                self.fc = (self.fc & 7) | ((val as u16) << 3);
                self.update_filter();
            }
            0x17 => {
                self.res = val >> 4;
                self.filt = val & 0x0f;
                self.update_filter();
            }
            0x18 => self.mode_vol = val,
            _ => {}
        }
    }

    fn env3(&self) -> u8 {
        let v = &self.v[2];
        match ENV_READ_DELAY {
            0 => v.env,
            n => v.env_d[n - 1],
        }
    }

    pub fn set_paddles(&mut self, x: u8, y: u8) {
        self.paddle_x = x;
        self.paddle_y = y;
    }

    pub fn samples(&self) -> &[f32] {
        &self.out
    }

    pub fn clear_samples(&mut self) {
        self.out.clear();
    }
}

impl Snap for Sid {
    fn snap(&mut self, s: &mut Snapper) {
        let mut m = (self.model == SidModel::Mos8580) as u8;
        m.snap(s);
        let mut rate = self.rate;
        rate.snap(s);
        for v in self.v.iter_mut() {
            v.snap(s);
        }
        self.fc.snap(s);
        self.res.snap(s);
        self.filt.snap(s);
        self.mode_vol.snap(s);
        self.paddle_x.snap(s);
        self.paddle_y.snap(s);
        self.bus.snap(s);
        self.bus_stamp.snap(s);
        self.cycle.snap(s);
        self.f_bp.snap(s);
        self.f_lp.snap(s);
        self.a_hist.snap(s);
        self.a_pos.snap(s);
        self.a_cnt.snap(s);
        self.ext_lp.snap(s);
        self.ext_hp.snap(s);
        self.b_hist.snap(s);
        self.b_pos.snap(s);
        self.b_d.snap(s);
        if s.is_loading() {
            if s.error().is_some() {
                return;
            }
            let ok = m <= 1
                && rate.is_finite()
                && (8000.0..=110_000.0).contains(&rate)
                && self.a_pos < NA
                && self.b_pos < NB
                && self.a_cnt < DEC
                // Nach einer Ausgabe steht b_d bis zu einem Schritt ueber ONE.
                && (0..=ONE + ((FA / rate) * ONE as f64).round() as i64).contains(&self.b_d)
                && self.v.iter().all(|v| v.state <= 2);
            if !ok {
                s.fail(SnapError::BadData);
                return;
            }
            self.model = if m == 1 { SidModel::Mos8580 } else { SidModel::Mos6581 };
            self.apply_rate(rate);
            self.apply_model();
            self.out.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R44: f64 = 44100.0;

    fn run(s: &mut Sid, n: usize) {
        for _ in 0..n {
            s.tick();
        }
    }

    fn freq_reg(hz: f64) -> u16 {
        (hz * 16777216.0 / CLOCK_HZ).round() as u16
    }

    fn real_hz(reg: u16) -> f64 {
        reg as f64 * CLOCK_HZ / 16777216.0
    }

    fn voice(s: &mut Sid, v: u8, freq: u16, pw: u16, ctrl: u8, ad: u8, sr: u8) {
        let b = v * 7;
        s.write(b, freq as u8);
        s.write(b + 1, (freq >> 8) as u8);
        s.write(b + 2, pw as u8);
        s.write(b + 3, (pw >> 8) as u8);
        s.write(b + 5, ad);
        s.write(b + 6, sr);
        s.write(b + 4, ctrl);
    }

    fn collect(s: &mut Sid, ticks: usize) -> Vec<f32> {
        s.clear_samples();
        run(s, ticks);
        s.samples().to_vec()
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as u32
        }
    }

    #[test]
    fn frequency_by_zero_crossings() {
        for &model in &[SidModel::Mos6581, SidModel::Mos8580] {
            for &hz in &[100.0, 440.0, 1000.0, 3000.0] {
                let mut s = Sid::new(model, 48000.0);
                let reg = freq_reg(hz);
                voice(&mut s, 0, reg, 0, 0x11, 0x00, 0xf0);
                s.write(0x18, 0x0f);
                run(&mut s, 300_000);
                let smp = collect(&mut s, 985_248);
                let mean = smp.iter().sum::<f32>() / smp.len() as f32;
                let mut c = 0;
                for w in smp.windows(2) {
                    if w[0] < mean && w[1] >= mean {
                        c += 1;
                    }
                }
                let want = real_hz(reg);
                assert!((c as f64 - want).abs() <= 2.0, "{model:?} {hz}: {c} vs {want}");
            }
        }
    }

    fn env3(s: &Sid) -> u8 {
        s.peek(0x1c)
    }

    #[test]
    fn envelope_attack_decay_release_timing() {
        for &(a, d) in &[(0usize, 0usize), (3, 3), (6, 6), (4, 1)] {
            let mut s = Sid::new(SidModel::Mos8580, R44);
            voice(&mut s, 2, 0, 0, 0x01, ((a << 4) | d) as u8, 0x00);
            let pa = RATE_PERIOD[a] as usize;
            let pd = RATE_PERIOD[d] as usize;
            let mut t = 0;
            while env3(&s) != 255 {
                s.tick();
                t += 1;
                assert!(t < 400_000);
            }
            assert_eq!(t, 255 * pa, "attack {a}");
            // decay to 0 with breakpoints 93,54,26,14,6
            let marks = [(93u8, 162usize), (54, 78), (26, 112), (14, 96), (6, 128), (0, 180)];
            let mut prev = 0;
            let mut t = 0;
            for &(lvl, steps) in &marks {
                while env3(&s) != lvl {
                    s.tick();
                    t += 1;
                    assert!(t < 5_000_000);
                }
                assert_eq!(t - prev, steps * pd, "decay {d} to {lvl}");
                prev = t;
            }
            // hold at zero
            run(&mut s, 200_000);
            assert_eq!(env3(&s), 0);
        }
    }

    #[test]
    fn envelope_sustain_and_release() {
        let mut s = Sid::new(SidModel::Mos6581, R44);
        voice(&mut s, 2, 0, 0, 0x01, 0x00, 0x80);
        run(&mut s, 30_000);
        assert_eq!(env3(&s), 0x88);
        run(&mut s, 50_000);
        assert_eq!(env3(&s), 0x88);
        s.write(0x12, 0x00); // gate off, release rate 0
        let mut t = 0;
        while env3(&s) != 0 {
            s.tick();
            t += 1;
            assert!(t < 200_000);
        }
        // from 136 down: 136->93 (43 ev) + 78 + 112 + 96 + 128 + 180
        let want = (43 + 78 + 112 + 96 + 128 + 180) * 9;
        assert!((t as i64 - want as i64).abs() <= 9, "{t} vs {want}");
    }

    #[test]
    fn envelope_adsr_delay_bug() {
        let mut s = Sid::new(SidModel::Mos8580, R44);
        voice(&mut s, 2, 0, 0, 0x01, 0x80, 0xf0); // attack 8 (period 392)
        run(&mut s, 100, );
        assert_eq!(env3(&s), 0);
        s.write(0x13, 0x00); // attack 0 (period 9) while counter (100) already past it
        run(&mut s, 5000);
        assert_eq!(env3(&s), 0, "counter must wrap through 0x7fff first");
        run(&mut s, 30_000);
        assert!(env3(&s) > 0);
        // and the not-buggy case: counter below the new period reacts immediately
        let mut s = Sid::new(SidModel::Mos8580, R44);
        voice(&mut s, 2, 0, 0, 0x01, 0x80, 0xf0);
        run(&mut s, 5);
        s.write(0x13, 0x00);
        run(&mut s, 100);
        assert!(env3(&s) > 5);
    }

    #[test]
    fn noise_lfsr_period_and_start() {
        let start = 0x7f_fffeu32;
        let mut x = start;
        let mut n = 0u32;
        loop {
            x = noise_next(x);
            n += 1;
            if x == start {
                break;
            }
            assert!(n < 9_000_000);
        }
        assert_eq!(n, (1 << 23) - 1);

        let mut s = Sid::new(SidModel::Mos8580, R44);
        // power-up value: only register bit 0 clear, so output taps (0,2,5,9,11,14,18,20) = 1111_1110
        voice(&mut s, 2, 0x1000, 0, 0x80, 0, 0xf0);
        s.tick();
        assert_eq!(s.peek(0x1b), 0xfe);
        // clocked (after a short pipeline delay) when accumulator bit 19 rises
        let mut refs = start;
        for k in 0..2000 {
            let before = s.v[2].shift;
            let mut guard = 0;
            while s.v[2].shift == before {
                s.tick();
                guard += 1;
                assert!(guard < 600, "no shift");
            }
            refs = noise_next(refs);
            assert_eq!(s.v[2].shift, refs, "step {k}");
            assert_eq!(s.peek(0x1b) as u32, noise_bits(refs), "step {k}");
        }
        // releasing the test bit clocks once with input = NOT bit 17
        s.write(0x12, 0x88);
        let before = s.v[2].shift;
        s.write(0x12, 0x80);
        assert_eq!(s.v[2].shift, ((before << 1) & 0x7f_ffff) | (!(before >> 17) & 1));
        // holding test long enough resets the register to all ones
        s.write(0x12, 0x88);
        run(&mut s, TEST_RESET_CYCLES as usize + 10);
        assert_eq!(s.v[2].shift, 0x7f_ffff);
    }

    #[test]
    fn hard_sync() {
        // voice 1 (index 0) is synced by voice 3 (index 2)
        let mut s = Sid::new(SidModel::Mos8580, R44);
        voice(&mut s, 0, 0x3777, 0, 0x22, 0, 0xf0);
        voice(&mut s, 2, 0x0431, 0, 0x01, 0, 0xf0);
        let mut seen = 0;
        for _ in 0..200_000 {
            let before = s.v[2].acc;
            s.tick();
            if before & 0x80_0000 == 0 && s.v[2].acc & 0x80_0000 != 0 {
                assert_eq!(s.v[0].acc, 0);
                seen += 1;
            }
        }
        assert!(seen > 5);
        // without sync the accumulator is not reset
        let mut s = Sid::new(SidModel::Mos8580, R44);
        voice(&mut s, 0, 0x3777, 0, 0x20, 0, 0xf0);
        voice(&mut s, 2, 0x0431, 0, 0x01, 0, 0xf0);
        let mut zero = 0;
        for _ in 0..200_000 {
            s.tick();
            if s.v[0].acc == 0 {
                zero += 1;
            }
        }
        assert!(zero < 2);
    }

    #[test]
    fn ring_modulation() {
        // voice 3 (index 2) triangle, ring source voice 2 (index 1)
        let mut s = Sid::new(SidModel::Mos8580, R44);
        voice(&mut s, 2, 0x1234, 0, 0x15, 0, 0xf0);
        voice(&mut s, 1, 0x0200, 0, 0x01, 0, 0xf0);
        let mut diff = 0;
        for _ in 0..100_000 {
            // 8580: the waveform selector sees the accumulator one cycle late
            let a = s.v[2].acc;
            s.tick();
            let src = s.v[1].acc & 0x80_0000 != 0;
            let plain = ((a >> 11) & 0xfff) as u16 ^ if a & 0x80_0000 != 0 { 0xfff } else { 0 };
            // ring modulation inverts the triangle while the source MSB is LOW (VICE ringmod test)
            let want = if src { plain } else { plain ^ 0xfff };
            assert_eq!(s.v[2].wave, want);
            assert_eq!(s.peek(0x1b), (want >> 4) as u8);
            if want != plain {
                diff += 1;
            }
        }
        assert!(diff > 10_000);
    }

    #[test]
    fn reads_osc3_env3_paddle_latch() {
        let mut s = Sid::new(SidModel::Mos6581, R44);
        s.set_paddles(0x12, 0xfe);
        assert_eq!(s.read(0x19), 0x12);
        assert_eq!(s.read(0x1a), 0xfe);
        // sawtooth OSC3: top 8 bits of the accumulator
        voice(&mut s, 2, 0x0100, 0, 0x20, 0, 0xf0);
        run(&mut s, 1000);
        assert_eq!(s.read(0x1b), (s.v[2].acc >> 16) as u8);
        assert_eq!(s.read(0x1b), ((0x55_5555u32 + 1000u32 * 0x100) >> 16) as u8);
        // write-only registers return the decaying bus value
        s.write(0x00, 0x5a);
        assert_eq!(s.read(0x00), 0x5a);
        assert_eq!(s.read(0x1d), 0x5a);
        run(&mut s, 0x1000);
        assert_eq!(s.read(0x04), 0x5a);
        run(&mut s, 0x2000);
        assert_eq!(s.read(0x04), 0);
        // 8580 holds the value much longer
        let mut s = Sid::new(SidModel::Mos8580, R44);
        s.write(0x00, 0xa5);
        run(&mut s, 0x20000);
        assert_eq!(s.read(0x00), 0xa5);
        run(&mut s, 0x100000);
        assert_eq!(s.read(0x00), 0);
    }

    #[test]
    fn floating_waveform_decays() {
        let mut s = Sid::new(SidModel::Mos6581, R44);
        voice(&mut s, 2, 0x0100, 0, 0x20, 0, 0xf0);
        run(&mut s, 5000);
        let v = s.peek(0x1b);
        assert!(v > 0);
        s.write(0x12, 0x00); // no waveform selected
        run(&mut s, 1000);
        assert_eq!(s.peek(0x1b), v, "holds last value");
        run(&mut s, 400_000);
        assert_eq!(s.peek(0x1b), 0);
    }

    fn tone_rms(model: SidModel, fc: u16, mode: u8, hz: f64, res: u8) -> f64 {
        let mut s = Sid::new(model, 48000.0);
        voice(&mut s, 1, freq_reg(hz), 0, 0x11, 0x00, 0xf0);
        s.write(0x15, (fc & 7) as u8);
        s.write(0x16, (fc >> 3) as u8);
        s.write(0x17, (res << 4) | 0x02);
        s.write(0x18, mode | 0x0f);
        run(&mut s, 200_000);
        let smp = collect(&mut s, 400_000);
        (smp.iter().map(|&x| (x as f64).powi(2)).sum::<f64>() / smp.len() as f64).sqrt()
    }

    #[test]
    fn filter_attenuates_where_expected() {
        for &model in &[SidModel::Mos6581, SidModel::Mos8580] {
            let lo = tone_rms(model, 100, 0x10, 200.0, 0);
            let hi = tone_rms(model, 100, 0x10, 4000.0, 0);
            assert!(lo > 0.02, "{model:?} lp low {lo}");
            assert!(hi < lo * 0.1, "{model:?} LP: {hi} vs {lo}");
            let lo = tone_rms(model, 100, 0x40, 100.0, 0);
            let hi = tone_rms(model, 100, 0x40, 4000.0, 0);
            assert!(hi > 0.02);
            assert!(lo < hi * 0.25, "{model:?} HP: {lo} vs {hi}");
            let f = if model == SidModel::Mos8580 { 614.0 } else { 473.0 };
            let mid = tone_rms(model, 100, 0x20, f, 0);
            let l = tone_rms(model, 100, 0x20, 50.0, 0);
            let h = tone_rms(model, 100, 0x20, 6000.0, 0);
            assert!(mid > l * 2.0 && mid > h * 2.0, "{model:?} BP {l} {mid} {h}");
            // resonance boosts the cutoff region
            let r0 = tone_rms(model, 100, 0x10, f, 0);
            let r15 = tone_rms(model, 100, 0x10, f, 15);
            assert!(r15 > r0 * 1.3, "{model:?} res {r0} {r15}");
            // unfiltered path is untouched by the cutoff
            let mut s = Sid::new(model, 48000.0);
            voice(&mut s, 1, freq_reg(4000.0), 0, 0x11, 0x00, 0xf0);
            s.write(0x17, 0x00);
            s.write(0x18, 0x1f);
            run(&mut s, 200_000);
            let smp = collect(&mut s, 200_000);
            let rms = (smp.iter().map(|&x| (x as f64).powi(2)).sum::<f64>() / smp.len() as f64).sqrt();
            assert!(rms > 0.05, "bypass {rms}");
        }
    }

    #[test]
    fn cutoff_curves() {
        let c = |m, f| cutoff_hz(m, f) as f64;
        let m8 = SidModel::Mos8580;
        let m6 = SidModel::Mos6581;
        let r8 = (c(m8, 1024) - c(m8, 0)) / (c(m8, 2047) - c(m8, 0));
        let r6 = (c(m6, 1024) - c(m6, 0)) / (c(m6, 2047) - c(m6, 0));
        assert!((r8 - 0.5).abs() < 0.02, "{r8}");
        assert!(r6 < 0.35, "{r6}");
        let mut prev = 0.0;
        for f in 0..2048 {
            let h = c(m6, f);
            assert!(h >= prev);
            prev = h;
        }
    }

    #[test]
    fn fuzz_no_nan_and_range() {
        for &model in &[SidModel::Mos6581, SidModel::Mos8580] {
            let mut s = Sid::new(model, 48000.0);
            let mut r = Rng(0x1234_5678_9abc_def1);
            let mut n = 0usize;
            for i in 0..4_000_000u32 {
                if i % 37 == 0 {
                    let reg = (r.next() % 0x19) as u8;
                    let mut val = r.next() as u8;
                    if reg == 0x18 && i % 3 == 0 {
                        val |= 0x7f; // many full-volume / all-mode cases
                    }
                    if reg == 0x17 && i % 5 == 0 {
                        val |= 0xff;
                    }
                    s.write(reg, val);
                }
                s.tick();
                if i % 1000 == 0 {
                    assert!(s.f_bp.is_finite() && s.f_lp.is_finite());
                }
                if i % 100_000 == 0 {
                    for &x in s.samples() {
                        assert!(x.is_finite() && (-1.0..=1.0).contains(&x), "{x}");
                        n += 1;
                    }
                    s.clear_samples();
                }
            }
            assert!(n > 1000);
        }
        // worst case: all voices loud, resonance max, everything through the filter
        for &model in &[SidModel::Mos6581, SidModel::Mos8580] {
            let mut s = Sid::new(model, 44100.0);
            for v in 0..3 {
                voice(&mut s, v, 0x2000 + v as u16 * 0x777, 0x800, 0x41, 0, 0xf0);
            }
            s.write(0x15, 7);
            s.write(0x16, 0xff);
            s.write(0x17, 0xf7);
            s.write(0x18, 0x7f);
            run(&mut s, 500_000);
            for &x in s.samples() {
                assert!(x.is_finite() && (-1.0..=1.0).contains(&x));
            }
            assert!(s.f_bp.abs() < 8.5 && s.f_lp.abs() < 8.5);
        }
    }

    #[test]
    fn dc_offset_volume_digi() {
        let step = |m| {
            let mut s = Sid::new(m, 48000.0);
            run(&mut s, 300_000);
            s.clear_samples();
            s.write(0x18, 0x0f);
            run(&mut s, 20_000);
            s.samples().iter().fold(0f32, |a, &x| a.max(x.abs()))
        };
        let a = step(SidModel::Mos6581);
        let b = step(SidModel::Mos8580);
        assert!(a > 0.1, "6581 digi step {a}");
        assert!(b < a * 0.25, "8580 {b} vs {a}");
    }

    fn goertzel(x: &[f32], fs: f64, f: f64) -> f64 {
        let n = x.len();
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &v) in x.iter().enumerate() {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
            let ph = 2.0 * std::f64::consts::PI * f * i as f64 / fs;
            re += v as f64 * w * ph.cos();
            im += v as f64 * w * ph.sin();
        }
        (re * re + im * im).sqrt()
    }

    #[test]
    fn alias_suppression() {
        for &fs in &[44100.0, 48000.0] {
            let mut s = Sid::new(SidModel::Mos8580, fs);
            let reg = freq_reg(3100.0);
            let f0 = real_hz(reg);
            voice(&mut s, 0, reg, 0, 0x21, 0x00, 0xf0);
            s.write(0x18, 0x0f);
            run(&mut s, 200_000);
            let smp = collect(&mut s, (CLOCK_HZ * 0.5) as usize);
            let fund = goertzel(&smp, fs, f0);
            let h5 = goertzel(&smp, fs, 5.0 * f0);
            assert!(h5 / fund > 0.1, "in-band harmonic kept: {}", h5 / fund);
            let mut k = 8;
            while (k as f64) * f0 < fs {
                let fh = k as f64 * f0;
                if fh > fs / 2.0 + 800.0 {
                    let alias = fs - fh;
                    let r = goertzel(&smp, fs, alias) / fund;
                    assert!(r < 10f64.powf(-60.0 / 20.0), "fs {fs} harmonic {k} alias at {alias}: {r}");
                }
                k += 1;
            }
        }
    }

    #[test]
    fn sample_count_per_second() {
        for &fs in &[44100.0, 48000.0, 96000.0] {
            let mut s = Sid::new(SidModel::Mos6581, fs);
            voice(&mut s, 0, 0x1000, 0, 0x11, 0, 0xf0);
            s.write(0x18, 0x0f);
            let mut total = 0usize;
            for _ in 0..985_248 / 1000 {
                run(&mut s, 1000);
                total += s.samples().len();
                s.clear_samples();
            }
            run(&mut s, 985_248 % 1000);
            total += s.samples().len();
            assert!((total as f64 - fs).abs() <= 2.0, "{fs}: {total}");
        }
    }

    #[test]
    fn sample_buffer_is_bounded_and_rate_change() {
        let mut s = Sid::new(SidModel::Mos6581, 44100.0);
        run(&mut s, 985_248 * 3);
        assert!(s.samples().len() <= 44100 + 64);
        assert!(s.samples().len() > 40_000);
        s.set_sample_rate(96000.0);
        s.clear_samples();
        run(&mut s, 98_525);
        assert!((s.samples().len() as f64 - 9600.0).abs() <= 3.0);
    }

    fn script(s: &mut Sid, r: &mut Rng, ticks: u32) {
        for i in 0..ticks {
            if i % 211 == 0 {
                let reg = (r.next() % 0x19) as u8;
                s.write(reg, r.next() as u8);
            }
            s.tick();
        }
    }

    #[test]
    fn snapshot_determinism() {
        for &(m1, m2) in &[(SidModel::Mos6581, SidModel::Mos8580), (SidModel::Mos8580, SidModel::Mos6581)] {
            let mut a = Sid::new(m1, 48000.0);
            let mut b = Sid::new(m2, 44100.0);
            let mut r = Rng(99);
            a.write(0x18, 0x1f);
            a.write(0x17, 0xf7);
            script(&mut a, &mut r, 150_000);
            let mut buf = vec![];
            a.snap(&mut Snapper::save(&mut buf));
            let mut sn = Snapper::load(&buf);
            b.snap(&mut sn);
            assert_eq!(sn.finish(), Ok(()));
            a.clear_samples();
            b.clear_samples();
            let mut ra = Rng(7);
            let mut rb = Rng(7);
            script(&mut a, &mut ra, 300_000);
            script(&mut b, &mut rb, 300_000);
            assert!(a.samples().len() > 100);
            assert_eq!(a.samples().len(), b.samples().len());
            assert!(a.samples().iter().zip(b.samples()).all(|(x, y)| x.to_bits() == y.to_bits()));
            let (mut ba, mut bb) = (vec![], vec![]);
            a.snap(&mut Snapper::save(&mut ba));
            b.snap(&mut Snapper::save(&mut bb));
            assert_eq!(ba, bb);
            // truncated data is rejected
            let mut c = Sid::new(m1, 48000.0);
            let mut sn = Snapper::load(&buf[..buf.len() / 2]);
            c.snap(&mut sn);
            assert!(sn.finish().is_err());
        }
    }

    #[test]
    #[ignore]
    fn bench_ns_per_tick() {
        let mut s = Sid::new(SidModel::Mos6581, 48000.0);
        voice(&mut s, 0, 0x2345, 0x800, 0x41, 0x24, 0xa8);
        voice(&mut s, 1, 0x1a31, 0, 0x21, 0x00, 0xf0);
        voice(&mut s, 2, 0x0777, 0, 0x81, 0x00, 0xf0);
        s.write(0x15, 3);
        s.write(0x16, 0x60);
        s.write(0x17, 0xc7);
        s.write(0x18, 0x1f);
        let n = 30_000_000u64;
        let t = std::time::Instant::now();
        for i in 0..n {
            s.tick();
            if i & 0xffff == 0 {
                s.clear_samples();
            }
        }
        let ns = t.elapsed().as_nanos() as f64 / n as f64;
        std::hint::black_box(&s);
        println!("SID: {ns:.1} ns per tick");
    }
}
