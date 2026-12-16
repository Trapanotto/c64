//! c64-vic: cycle-exact MOS 6569R3 (PAL VIC-II).
//!
//! Model (after the behaviour described in C. Bauer's VIC-II article):
//! 312 lines x 63 cycles. Pixel group `c` (1..=63) of line `l` is framebuffer
//! row `l`, columns `(c-1)*8 .. (c-1)*8+7`; the sprite X coordinate of a column
//! is `(col + 404) % 504`, so group 1 starts at X = $194. The pixel output lags
//! the bus by one cycle: group `c` is output at the start of tick `c+1` (group
//! 63 of line `l` at tick 1 of line `l+1`; the frame completes there, still
//! every 19656 ticks), so data from the g-access in phi1 of cycle 16 appears
//! from X=$18 on during the following cycle, as on the 6569.
//!
//! Per cycle (phi1 / phi2):
//! *  1..10  sprites 3..7: p-access+s-access / s-access+s-access
//! * 11..14  refresh / -          * 15  refresh / c-access (bad line)
//! * 16..54  g-access / c-access  * 55  g-access / -
//! * 56,57   idle ($3FFF) / -     * 58..63 sprites 0..2
//!
//! Timing of CPU register writes (they happen after `tick()` of cycle N):
//! all pixel-side effects are seen from the first pixel of group N, i.e.
//! framebuffer column `(N-1)*8`, for the whole group: colour registers,
//! $D011 ECM/BMM (pixel decoding), DEN/RSEL (border unit), $D016 MCM (decoding),
//! CSEL (border compares) and XSCROLL (sequencer load point), sprite X/MC/
//! expansion/priority. Fetch-side effects use the register values valid at the
//! fetch: $D018 and ECM/BMM addressing and YSCROLL (bad-line condition) from
//! cycle N+1 on. Consequences: the side border opens only when CSEL is cleared
//! by a write in cycle 56 (X=$14F is in group 55 pixel 3, X=$158 in group 56
//! pixel 4; 40-col left compare in group 16 pixel 4). Top/bottom border opens
//! when RSEL is changed in the lines between the two compare values (e.g. $F9).
//! Graphics data fetched in cycle N is loaded into the sequencer at pixel
//! 4+XSCROLL of group N (40-column window = X $18). While the vertical border
//! flip-flop is set the sequencer outputs background colour 0 and graphics
//! never count as foreground (no sprite-background collisions).
//!
//! Exceptions to "takes effect next tick": raster compare ($D011 bit 7, $D012)
//! and $D019/$D01A act immediately on `irq()`; a $D017 write in cycle 15 applies
//! the sprite-crunch formula to MC; DEN set by a write during line $30 latches
//! the bad-line enable immediately.
#![forbid(unsafe_code)]

use c64_common::{Snap, Snapper, VicMem};

pub const FB_W: usize = 504;
pub const FB_H: usize = 312;
const LINES: u16 = 312;
const PEND: usize = 8;

/// Sprite X coordinate of pixel 0 of each cycle (index 1..=63).
static X0: [u16; 64] = {
    let mut t = [0u16; 64];
    let mut c = 1;
    while c < 64 {
        t[c] = (((c - 1) * 8 + 404) % 504) as u16;
        c += 1;
    }
    t
};

/// Sprites whose DMA pulls BA low in a given cycle (window p-3 ..= p+1,
/// p = cycle of the sprite's p-access).
static SPR_BA: [u8; 64] = {
    let mut t = [0u8; 64];
    let mut n = 0;
    while n < 8 {
        let p: i32 = if n < 3 { 58 + 2 * n } else { 1 + 2 * (n - 3) };
        let mut k = -3;
        while k <= 1 {
            let mut c = p + k;
            if c < 1 {
                c += 63
            }
            if c > 63 {
                c -= 63
            }
            t[c as usize] |= 1 << n;
            k += 1;
        }
        n += 1;
    }
    t
};

pub struct Vic {
    regs: [u8; 64],
    line: u16,
    cyc: u8,
    cmp_line: u16,
    irq_match: bool,
    irq_flags: u8,
    // video matrix / display logic
    vc: u16,
    vcbase: u16,
    rc: u8,
    vmli: u8,
    display: bool,
    bad: bool,
    den_latch: bool,
    disp_pending: bool,
    vbuf: [u8; 64],
    cbuf: [u8; 64],
    refresh: u8,
    ba_low: bool,
    ba_cnt: u8,
    // graphics pipeline
    g_fetched: bool,
    g_data: u8,
    g_vm: u8,
    g_col: u8,
    lat_data: u8,
    lat_vm: u8,
    lat_col: u8,
    gsr: u8,
    gvm: u8,
    gcol: u8,
    gmcff: bool,
    gpair: u8,
    // border
    main_ff: bool,
    vert_ff: bool,
    vblank: bool,
    // sprites
    sp_ptr: [u8; 8],
    sp_mc: [u8; 8],
    sp_mcbase: [u8; 8],
    sp_dma: u8,
    sp_disp: u8,
    sp_yff: u8,
    sp_sr: [u32; 8],
    sp_cnt: [u8; 8],
    sp_cur: [u8; 8],
    sp_active: u8,
    sp_xff: u8,
    sp_mcff: u8,
    coll_ss: u8,
    coll_sb: u8,
    coll_ss_pend: u8,
    coll_sb_pend: u8,
    coll_clr: u8,
    // light pen
    lpx: u8,
    lpy: u8,
    lp_low: bool,
    lp_done: bool,
    last_phi1: u8,
    last_codes: [u8; 8],
    last_base: u32,
    // pixel-side copies of $D000-$D01F and their pending changes
    rr: [u8; 32],
    gseq: u32,
    pend_n: u8,
    pend_at: [u32; PEND],
    pend_reg: [u8; PEND],
    pend_mask: [u8; PEND],
    pend_val: [u8; PEND],
    pub tune: [u8; 8],
    frame_ready: bool,
    started: bool,
    front: Vec<u8>,
    back: Vec<u8>,
}

impl Default for Vic {
    fn default() -> Self {
        Self::new()
    }
}

impl Vic {
    fn blank() -> Self {
        Vic {
            regs: [0; 64],
            line: LINES - 1,
            cyc: 63,
            cmp_line: LINES - 1,
            irq_match: false,
            irq_flags: 0,
            vc: 0,
            vcbase: 0,
            rc: 0,
            vmli: 0,
            display: false,
            bad: false,
            den_latch: false,
            disp_pending: false,
            vbuf: [0; 64],
            cbuf: [0; 64],
            refresh: 0xff,
            ba_low: false,
            ba_cnt: 0,
            g_fetched: false,
            g_data: 0,
            g_vm: 0,
            g_col: 0,
            lat_data: 0,
            lat_vm: 0,
            lat_col: 0,
            gsr: 0,
            gvm: 0,
            gcol: 0,
            gmcff: false,
            gpair: 0,
            main_ff: true,
            vert_ff: true,
            vblank: true,
            sp_ptr: [0; 8],
            sp_mc: [0; 8],
            sp_mcbase: [0; 8],
            sp_dma: 0,
            sp_disp: 0,
            sp_yff: 0xff,
            sp_sr: [0; 8],
            sp_cnt: [0; 8],
            sp_cur: [0; 8],
            sp_active: 0,
            sp_xff: 0,
            sp_mcff: 0,
            coll_ss: 0,
            coll_sb: 0,
            coll_ss_pend: 0,
            coll_sb_pend: 0,
            coll_clr: 0,
            lpx: 0,
            lpy: 0,
            lp_low: false,
            lp_done: false,
            last_phi1: 0xff,
            last_codes: [0x20; 8],
            last_base: 0,
            rr: [0; 32],
            gseq: 0,
            pend_n: 0,
            pend_at: [0; PEND],
            pend_reg: [0; PEND],
            pend_mask: [0; PEND],
            pend_val: [0; PEND],
            tune: [4, 0, 4, 1, 2, 3, 2, 0],
            frame_ready: false,
            started: false,
            front: Vec::new(),
            back: Vec::new(),
        }
    }

    pub fn new() -> Self {
        let mut v = Self::blank();
        v.front = vec![0; FB_W * FB_H];
        v.back = vec![0; FB_W * FB_H];
        v
    }

    pub fn reset(&mut self) {
        let front = std::mem::take(&mut self.front);
        let back = std::mem::take(&mut self.back);
        let tune = self.tune;
        *self = Self::blank();
        self.tune = tune;
        self.front = front;
        self.back = back;
    }

    #[inline]
    pub fn ba(&self) -> bool {
        !self.ba_low
    }
    #[inline]
    pub fn irq(&self) -> bool {
        self.irq_flags & self.regs[0x1a] & 0x0f != 0
    }
    pub fn raster(&self) -> u16 {
        self.line
    }
    pub fn cycle(&self) -> u8 {
        self.cyc
    }
    pub fn last_phi1(&self) -> u8 {
        self.last_phi1
    }
    pub fn framebuffer(&self) -> &[u8] {
        &self.front
    }
    pub fn take_frame(&mut self) -> bool {
        std::mem::replace(&mut self.frame_ready, false)
    }

    /// Light pen input (true = line low). A falling edge latches the beam
    /// position once per frame: LPX = X of pixel 0 of the current cycle / 2,
    /// LPY = raster line, and sets IRQ bit 3.
    pub fn set_lightpen(&mut self, low: bool) {
        if low && !self.lp_low && !self.lp_done {
            self.lp_done = true;
            self.lpx = (X0[self.cyc.clamp(1, 63) as usize] >> 1) as u8;
            self.lpy = self.line as u8;
            self.irq_flags |= 8;
        }
        self.lp_low = low;
    }

    fn raster_cmp_value(&self) -> u16 {
        self.regs[0x12] as u16 | ((self.regs[0x11] as u16 & 0x80) << 1)
    }

    fn update_raster_irq(&mut self) {
        let m = self.cmp_line == self.raster_cmp_value();
        if m && !self.irq_match {
            self.irq_flags |= 1;
        }
        self.irq_match = m;
    }

    pub fn peek(&self, reg: u8) -> u8 {
        let r = (reg & 0x3f) as usize;
        match r {
            0x11 => (self.regs[0x11] & 0x7f) | (((self.line >> 8) as u8) << 7),
            0x12 => self.line as u8,
            0x13 => self.lpx,
            0x14 => self.lpy,
            0x16 => self.regs[0x16] | 0xc0,
            0x18 => self.regs[0x18] | 0x01,
            0x19 => self.irq_flags | 0x70 | if self.irq() { 0x80 } else { 0 },
            0x1a => self.regs[0x1a] | 0xf0,
            0x1e => self.coll_ss,
            0x1f => self.coll_sb,
            0x20..=0x2e => self.regs[r] | 0xf0,
            0x2f..=0x3f => 0xff,
            _ => self.regs[r],
        }
    }

    pub fn read(&mut self, reg: u8) -> u8 {
        let v = self.peek(reg);
        match reg & 0x3f {
            // reading clears the register including all collisions up to the
            // end of the next pixel group (spritevssprite)
            0x1e => {
                self.coll_ss = 0;
                self.coll_ss_pend = 0;
                self.coll_clr |= 1;
            }
            0x1f => {
                self.coll_sb = 0;
                self.coll_sb_pend = 0;
                self.coll_clr |= 2;
            }
            _ => {}
        }
        v
    }

    pub fn write(&mut self, reg: u8, val: u8) {
        let r = (reg & 0x3f) as usize;
        if r <= 0x1d {
            self.schedule_write(r, val);
        }
        match r {
            0x11 => {
                self.regs[r] = val;
                if self.line == 0x30 && val & 0x10 != 0 {
                    self.den_latch = true;
                }
                // the bad line condition is compared with the raster line of
                // the write cycle; in cycle 63 the next tick already counts
                // the new line (fldscroll: YSCROLL = line & 7 in cycle 63)
                if self.cyc == 63 && self.den_latch && (0x30..=0xf7).contains(&self.line) && (self.line as u8 & 7) == val & 7 {
                    self.disp_pending = true;
                }
                self.update_raster_irq();
            }
            0x12 => {
                self.regs[r] = val;
                self.update_raster_irq();
            }
            0x13 | 0x14 | 0x1e | 0x1f | 0x2f..=0x3f => {}
            0x17 => {
                if self.cyc == 15 {
                    // sprite crunch: flip-flop reset and being set now
                    let crunch = !self.sp_yff & !val;
                    for n in 0..8 {
                        if crunch & (1 << n) != 0 {
                            let (b, m) = (self.sp_mcbase[n], self.sp_mc[n]);
                            self.sp_mc[n] = (0x2a & (b & m)) | (0x15 & (b | m));
                        }
                    }
                }
                self.sp_yff |= !val;
                self.regs[r] = val;
            }
            0x19 => self.irq_flags &= !val & 0x0f,
            0x20..=0x2e => {
                self.regs[r] = val;
                self.recolour(r as u8, val);
            }
            0x1a => self.regs[r] = val & 0x0f,
            _ => self.regs[r] = val,
        }
    }

    /// Schedules the pixel-side effect of a register write in the current
    /// cycle: field `mask` of `reg` changes `delay` pixels after the start of
    /// the group of this cycle.
    fn schedule(&mut self, reg: u8, mask: u8, val: u8, delay: u8) {
        let at = self.gseq.wrapping_mul(8).wrapping_add(delay as u32);
        let mut i = self.pend_n as usize;
        if i == PEND {
            // cannot happen with delays < 16; apply the oldest now
            self.pop_pending();
            i -= 1;
        }
        while i > 0 && self.pend_at[i - 1].wrapping_sub(at) as i32 > 0 {
            self.pend_at[i] = self.pend_at[i - 1];
            self.pend_reg[i] = self.pend_reg[i - 1];
            self.pend_mask[i] = self.pend_mask[i - 1];
            self.pend_val[i] = self.pend_val[i - 1];
            i -= 1;
        }
        self.pend_at[i] = at;
        self.pend_reg[i] = reg;
        self.pend_mask[i] = mask;
        self.pend_val[i] = val;
        self.pend_n += 1;
    }

    fn pop_pending(&mut self) {
        let r = self.pend_reg[0] as usize & 0x1f;
        let m = self.pend_mask[0];
        self.rr[r] = (self.rr[r] & !m) | (self.pend_val[0] & m);
        let n = self.pend_n as usize;
        self.pend_at.copy_within(1..n, 0);
        self.pend_reg.copy_within(1..n, 0);
        self.pend_mask.copy_within(1..n, 0);
        self.pend_val.copy_within(1..n, 0);
        self.pend_n -= 1;
    }

    /// Pixel-side registers: their render copies change after a delay.
    fn schedule_write(&mut self, r: usize, val: u8) {
        let t = self.tune;
        match r {
            0x00..=0x10 => self.schedule(r as u8, 0xff, val, t[0]),
            0x11 => {
                self.schedule(0x11, 0x60, val, t[1]);
                self.schedule(0x11, 0x9f, val, 0);
            }
            0x16 => {
                self.schedule(0x16, 0x07, val, t[2]);
                self.schedule(0x16, 0x10, val, t[3]);
                self.schedule(0x16, 0xe8, val, t[7]);
            }
            0x1b => self.schedule(0x1b, 0xff, val, t[4]),
            0x1c => self.schedule(0x1c, 0xff, val, t[5]),
            0x1d => self.schedule(0x1d, 0xff, val, t[6]),
            _ => {}
        }
    }

    /// A colour register written in cycle N takes effect at pixel 5 of group
    /// N-1, which has already been output: patch its pixels 5..7 that show
    /// this register.
    fn recolour(&mut self, r: u8, val: u8) {
        if !self.started {
            return;
        }
        let base = self.last_base as usize;
        // group 63 of the last line has already been moved to the front buffer
        let buf = if base == (FB_H - 1) * FB_W + 62 * 8 { &mut self.front } else { &mut self.back };
        for p in 5..8 {
            if self.last_codes[p] == r {
                buf[base + p] = val & 15;
            }
        }
    }

    // ---------------------------------------------------------------- accesses

    #[inline]
    fn vm_base(&self) -> u16 {
        ((self.regs[0x18] as u16) & 0xf0) << 6
    }

    #[inline]
    fn idle_access<M: VicMem>(&mut self, mem: &mut M) {
        self.last_phi1 = mem.vic_read(0x3fff);
    }

    #[inline]
    fn c_access<M: VicMem>(&mut self, mem: &mut M) {
        if self.bad {
            let i = (self.vmli & 63) as usize;
            if self.ba_cnt >= 4 {
                self.vbuf[i] = mem.vic_read(self.vm_base() | self.vc);
                self.cbuf[i] = mem.color_read(self.vc) & 0x0f;
            } else {
                // AEC still high: the CPU drives the bus
                self.vbuf[i] = 0xff;
                self.cbuf[i] = 0x0f;
            }
        }
    }

    #[inline]
    fn g_access<M: VicMem>(&mut self, mem: &mut M) {
        let r11 = self.regs[0x11];
        let ecm = r11 & 0x40 != 0;
        if self.display {
            let i = (self.vmli & 63) as usize;
            let vm = self.vbuf[i];
            let mut a = if r11 & 0x20 != 0 {
                ((self.regs[0x18] as u16 & 0x08) << 10) | (self.vc << 3) | self.rc as u16
            } else {
                ((self.regs[0x18] as u16 & 0x0e) << 10) | ((vm as u16) << 3) | self.rc as u16
            };
            if ecm {
                a &= 0x39ff;
            }
            self.g_data = mem.vic_read(a);
            self.g_vm = vm;
            self.g_col = self.cbuf[i];
            self.vc = (self.vc + 1) & 0x3ff;
            self.vmli = (self.vmli + 1) & 63;
        } else {
            self.g_data = mem.vic_read(if ecm { 0x39ff } else { 0x3fff });
            self.g_vm = 0;
            self.g_col = 0;
        }
        self.last_phi1 = self.g_data;
        self.g_fetched = true;
    }

    #[inline]
    fn p_access<M: VicMem>(&mut self, mem: &mut M, n: usize) {
        let v = mem.vic_read(self.vm_base() | 0x3f8 | n as u16);
        self.sp_ptr[n] = v;
        self.last_phi1 = v;
    }

    #[inline]
    fn s_access<M: VicMem>(&mut self, mem: &mut M, n: usize, byte: u32, phi2: bool) {
        if self.sp_dma & (1 << n) != 0 {
            let d = if phi2 && self.ba_cnt < 4 {
                0xff
            } else {
                mem.vic_read(((self.sp_ptr[n] as u16) << 6) | self.sp_mc[n] as u16)
            };
            if !phi2 {
                self.last_phi1 = d;
            }
            let sh = 16 - 8 * byte;
            self.sp_sr[n] = (self.sp_sr[n] & !(0xff << sh)) | ((d as u32) << sh);
            self.sp_mc[n] = (self.sp_mc[n] + 1) & 63;
        } else if !phi2 {
            self.idle_access(mem);
        }
    }

    fn sprite_dma_check(&mut self) {
        let en = self.regs[0x15] & !self.sp_dma;
        if en == 0 {
            return;
        }
        let y = self.line as u8;
        for n in 0..8 {
            let b = 1u8 << n;
            if en & b != 0 && self.regs[1 + 2 * n] == y {
                self.sp_dma |= b;
                self.sp_mcbase[n] = 0;
                if self.regs[0x17] & b != 0 {
                    self.sp_yff &= !b;
                }
            }
        }
    }

    // -------------------------------------------------------------------- tick

    pub fn tick<M: VicMem>(&mut self, mem: &mut M) {
        // Pixel output lags the bus by one cycle: tick N+1 first outputs pixel
        // group N, using the state at the end of cycle N (incl. CPU writes of N).
        if self.started {
            self.render(self.cyc);
            if self.cyc == 63 && self.line == LINES - 1 {
                std::mem::swap(&mut self.front, &mut self.back);
                self.frame_ready = true;
            }
        } else {
            self.started = true;
        }
        if self.cyc >= 63 {
            self.cyc = 1;
            self.line = if self.line + 1 >= LINES { 0 } else { self.line + 1 };
        } else {
            self.cyc += 1;
        }
        let c = self.cyc;
        let line = self.line;
        if c == 1 {
            if line == 0 {
                self.vcbase = 0;
                self.refresh = 0xff;
                self.lp_done = false;
                self.den_latch = false;
            } else {
                self.cmp_line = line;
                self.update_raster_irq();
            }
        } else if c == 2 && line == 0 {
            self.cmp_line = 0;
            self.update_raster_irq();
        }
        let r11 = self.regs[0x11];
        // vertical border flip-flop: set in every cycle in which the raster
        // line equals the bottom compare value (vborder2: RSEL cleared for a
        // few cycles anywhere in line 247 closes the border); reset at the
        // start of the top line if DEN is set ("cycle 63" rule; denrsel:
        // clearing DEN in cycle 1 of line 51 is too late)
        let (top, bottom) = if r11 & 0x08 != 0 { (51, 251) } else { (55, 247) };
        if line == bottom {
            self.vert_ff = true;
        } else if c == 1 && line == top && r11 & 0x10 != 0 {
            self.vert_ff = false;
        }
        if line == 0x30 && r11 & 0x10 != 0 {
            self.den_latch = true;
        }
        let was_bad = self.bad;
        self.bad = self.den_latch && (0x30..=0xf7).contains(&line) && (line as u8 & 7) == r11 & 7;
        // a bad line condition switches to display state at the end of the
        // cycle in which it arises: the g-access of that cycle is still an
        // idle access (dmadelay test1-2a-18)
        let new_bad = self.bad && !was_bad;
        if self.bad && !new_bad {
            self.display = true;
        }
        self.g_fetched = false;

        // first-phase bookkeeping
        match c {
            14 => {
                self.vc = self.vcbase;
                self.vmli = 0;
                if self.bad {
                    self.rc = 0;
                }
            }
            16 => {
                for n in 0..8 {
                    let b = 1u8 << n;
                    if self.sp_yff & b != 0 {
                        self.sp_mcbase[n] = self.sp_mc[n];
                    }
                    if self.sp_dma & b != 0 && self.sp_mcbase[n] == 63 {
                        self.sp_dma &= !b;
                    }
                }
            }
            55 => {
                self.sp_yff ^= self.regs[0x17];
                self.sprite_dma_check();
            }
            56 => self.sprite_dma_check(),
            58 => {
                let y = line as u8;
                for n in 0..8 {
                    let b = 1u8 << n;
                    self.sp_mc[n] = self.sp_mcbase[n];
                    if self.sp_dma & b != 0 {
                        if self.regs[1 + 2 * n] == y {
                            self.sp_disp |= b;
                        }
                    } else {
                        self.sp_disp &= !b;
                    }
                }
                if self.rc == 7 {
                    self.vcbase = self.vc;
                    if !self.bad {
                        self.display = false;
                    }
                }
                if self.display || self.bad {
                    self.rc = (self.rc + 1) & 7;
                }
            }
            _ => {}
        }

        // BA for this cycle
        let ba = (self.bad && (12..=54).contains(&c)) || self.sp_dma & SPR_BA[c as usize] != 0;
        self.ba_low = ba;
        self.ba_cnt = if ba { (self.ba_cnt + 1).min(8) } else { 0 };

        // memory accesses
        match c {
            1..=10 => {
                let n = ((c - 1) >> 1) as usize + 3;
                if c & 1 == 1 {
                    self.p_access(mem, n);
                    self.s_access(mem, n, 0, true);
                } else {
                    self.s_access(mem, n, 1, false);
                    self.s_access(mem, n, 2, true);
                }
            }
            11..=15 => {
                self.last_phi1 = mem.vic_read(0x3f00 | self.refresh as u16);
                self.refresh = self.refresh.wrapping_sub(1);
                if c == 15 {
                    self.c_access(mem);
                }
            }
            16..=54 => {
                self.g_access(mem);
                self.c_access(mem);
            }
            55 => self.g_access(mem),
            56 | 57 => self.idle_access(mem),
            _ => {
                let n = ((c - 58) >> 1) as usize;
                if c & 1 == 0 {
                    self.p_access(mem, n);
                    self.s_access(mem, n, 0, true);
                } else {
                    self.s_access(mem, n, 1, false);
                    self.s_access(mem, n, 2, true);
                }
            }
        }

        if new_bad || self.disp_pending {
            self.display = true;
            self.disp_pending = false;
        }
    }

    // ------------------------------------------------------------------ pixels

    /// Outputs pixel group `c` (columns (c-1)*8..) of row `self.line`.
    fn render(&mut self, c: u8) {
        let col0 = (c as usize - 1) * 8;
        let base = self.line as usize * FB_W + col0;
        self.last_base = base as u32;
        if self.coll_ss_pend | self.coll_sb_pend != 0 {
            let (ss, sb) = (self.coll_ss_pend, self.coll_sb_pend);
            self.coll_ss_pend = 0;
            self.coll_sb_pend = 0;
            self.add_collisions(ss, sb);
        }
        let gpos = self.gseq.wrapping_mul(8);
        self.gseq = self.gseq.wrapping_add(1);
        // register changes due before or within this group
        while self.pend_n > 0 && self.pend_at[0].wrapping_sub(gpos) as i32 <= 0 {
            self.pop_pending();
        }
        let in_group = self.pend_n > 0 && self.pend_at[0].wrapping_sub(gpos) < 8;
        let r11 = self.rr[0x11];
        let r16 = self.rr[0x16];
        let border = self.regs[0x20] & 15;
        let csel = r16 & 8 != 0;
        let lp = (if csel { 124usize } else { 131 }).wrapping_sub(col0);
        let rp = (if csel { 444usize } else { 435 }).wrapping_sub(col0);
        let load_p = ((r16 + 4) & 7) as usize;

        // sprites whose X matches inside this cycle
        let mut start = [8u8; 8];
        let mut work = self.sp_active;
        let cand = self.sp_disp & !self.sp_active;
        if cand != 0 {
            let x0 = X0[c as usize];
            let msb = self.rr[0x10];
            for n in 0..8 {
                if cand & (1 << n) != 0 {
                    let x = self.rr[2 * n] as u16 | (((msb >> n) as u16 & 1) << 8);
                    if x < 504 {
                        let off = (x + 504 - x0) % 504;
                        if off < 8 {
                            start[n] = off as u8;
                            work |= 1 << n;
                        }
                    }
                }
            }
        }

        let mut gsr = self.gsr;
        let mut gmcff = self.gmcff;
        let mut gpair = self.gpair;

        if self.main_ff && lp >= 8 && rp >= 8 && work == 0 && !in_group {
            // fast path: whole cycle in the border, no sprite pixels
            self.coll_clr = 0;
            self.back[base..base + 8].fill(border);
            self.last_codes = [0x20; 8];
            for p in 0..8 {
                if p == 4 {
                    self.latch();
                }
                if p == load_p {
                    self.load_seq(&mut gsr, self.vblank);
                    gmcff = false;
                }
                if !gmcff {
                    gpair = gsr >> 6;
                }
                gsr <<= 1;
                gmcff = !gmcff;
            }
            self.gsr = gsr;
            self.gmcff = gmcff;
            self.gpair = gpair;
            return;
        }

        let mut mode = ((r11 >> 4) & 6) | ((r16 >> 4) & 1);
        // colour codes: < 16 literal colour, otherwise a colour register (resolved below)
        const BG: [u8; 4] = [0x21, 0x22, 0x23, 0x24];
        let bg = BG;
        let line = self.line;
        let (mut top, mut bottom) = if r11 & 8 != 0 { (51, 251) } else { (55, 247) };
        let mut den = r11 & 0x10 != 0;
        let (mut lp, mut rp, mut load_p) = (lp, rp, load_p);
        let mut main = self.main_ff;
        let mut vert = self.vert_ff;
        let mut vblank = self.vblank;
        let mut prio = self.rr[0x1b];
        let mut smc = self.rr[0x1c];
        let mut sxe = self.rr[0x1d];

        let mut outbuf = [0u8; 8];
        for (p, out_px) in outbuf.iter_mut().enumerate() {
            if in_group {
                let pos = gpos.wrapping_add(p as u32);
                let mut changed = false;
                while self.pend_n > 0 && self.pend_at[0] == pos {
                    self.pop_pending();
                    changed = true;
                }
                if changed {
                    let (r11, r16) = (self.rr[0x11], self.rr[0x16]);
                    mode = ((r11 >> 4) & 6) | ((r16 >> 4) & 1);
                    (top, bottom) = if r11 & 8 != 0 { (51, 251) } else { (55, 247) };
                    den = r11 & 0x10 != 0;
                    let csel = r16 & 8 != 0;
                    lp = (if csel { 124usize } else { 131 }).wrapping_sub(col0);
                    rp = (if csel { 444usize } else { 435 }).wrapping_sub(col0);
                    load_p = ((r16 + 4) & 7) as usize;
                    prio = self.rr[0x1b];
                    smc = self.rr[0x1c];
                    sxe = self.rr[0x1d];
                    // X compare for sprites not yet started
                    let cand = self.sp_disp & !self.sp_active;
                    let x0 = X0[c as usize];
                    let msb = self.rr[0x10];
                    for n in 0..8 {
                        let b = 1u8 << n;
                        if cand & b != 0 {
                            work &= !b;
                            start[n] = 8;
                            let x = self.rr[2 * n] as u16 | (((msb >> n) as u16 & 1) << 8);
                            if x < 504 {
                                let off = (x + 504 - x0) % 504;
                                if off < 8 && off as usize >= p {
                                    start[n] = off as u8;
                                    work |= b;
                                }
                            }
                        }
                    }
                }
            }
            if p == rp {
                main = true;
            }
            if p == lp {
                if line == bottom {
                    vert = true;
                } else if line == top && den {
                    vert = false;
                }
                if !vert {
                    main = false;
                }
                // graphics are blanked by the state latched here (vborder2-36:
                // the flip-flop set later in the line does not blank it)
                vblank = vert;
            }

            if p == 4 {
                self.latch();
            }
            if p == load_p {
                self.load_seq(&mut gsr, vblank);
                gmcff = false;
            }
            if !gmcff {
                gpair = gsr >> 6;
            }
            let gbit = gsr & 0x80 != 0;
            gsr <<= 1;
            gmcff = !gmcff;

            // in the vertical border the sequencer gets no pixel data
            let (gvm, gcol) = (self.gvm, self.gcol);
            let (gbit, gpair) = if vblank { (false, 0) } else { (gbit, gpair) };
            let (mut out, fg) = {
                match mode {
                    0 => {
                        if gbit {
                            (gcol, true)
                        } else {
                            (bg[0], false)
                        }
                    }
                    1 => {
                        if gcol & 8 != 0 {
                            let col = match gpair {
                                0 => bg[0],
                                1 => bg[1],
                                2 => bg[2],
                                _ => gcol & 7,
                            };
                            (col, gpair >= 2)
                        } else if gbit {
                            (gcol & 7, true)
                        } else {
                            (bg[0], false)
                        }
                    }
                    2 => {
                        if gbit {
                            (gvm >> 4, true)
                        } else {
                            (gvm & 15, false)
                        }
                    }
                    3 => {
                        let col = match gpair {
                            0 => bg[0],
                            1 => gvm >> 4,
                            2 => gvm & 15,
                            _ => gcol,
                        };
                        (col, gpair >= 2)
                    }
                    4 => {
                        if gbit {
                            (gcol, true)
                        } else {
                            (bg[(gvm >> 6) as usize], false)
                        }
                    }
                    5 => (0, if gcol & 8 != 0 { gpair >= 2 } else { gbit }),
                    6 => (0, gbit),
                    _ => (0, gpair >= 2),
                }
            };

            if work != 0 {
                let mut seen = 0u8;
                let mut first = 0usize;
                let mut fcode = 0u8;
                let mut w = work;
                while w != 0 {
                    let n = w.trailing_zeros() as usize;
                    let b = 1u8 << n;
                    w &= w - 1;
                    if self.sp_active & b == 0 {
                        if start[n] as usize != p {
                            continue;
                        }
                        self.sp_active |= b;
                        self.sp_cnt[n] = 24;
                        self.sp_xff &= !b;
                        self.sp_mcff &= !b;
                        self.sp_cur[n] = ((self.sp_sr[n] >> 22) & 3) as u8;
                    }
                    let sr = self.sp_sr[n];
                    let code = if smc & b != 0 { self.sp_cur[n] } else { ((sr >> 22) & 2) as u8 };
                    if code != 0 {
                        if seen == 0 {
                            first = n;
                            fcode = code;
                        }
                        seen |= b;
                    }
                    let clock = if sxe & b != 0 {
                        self.sp_xff ^= b;
                        self.sp_xff & b == 0
                    } else {
                        true
                    };
                    if clock {
                        let sr = (sr << 1) & 0xff_ffff;
                        self.sp_sr[n] = sr;
                        self.sp_mcff ^= b;
                        if self.sp_mcff & b == 0 {
                            self.sp_cur[n] = ((sr >> 22) & 3) as u8;
                        }
                        self.sp_cnt[n] -= 1;
                        if self.sp_cnt[n] == 0 {
                            self.sp_active &= !b;
                            work &= !b;
                        }
                    }
                }
                if seen != 0 {
                    // collisions of pixels 4..7 reach the registers one cycle later
                    let ss = if seen & (seen - 1) != 0 { seen } else { 0 };
                    let sb = if fg { seen } else { 0 };
                    if p < 4 {
                        self.add_collisions(ss, sb);
                    } else {
                        if self.coll_clr & 1 == 0 {
                            self.coll_ss_pend |= ss;
                        }
                        if self.coll_clr & 2 == 0 {
                            self.coll_sb_pend |= sb;
                        }
                    }
                    if !(fg && prio & (1 << first) != 0) {
                        out = match fcode {
                            1 => 0x25,
                            2 => 0x27 + first as u8,
                            _ => 0x26,
                        };
                    }
                }
            }
            *out_px = if main { 0x20 } else { out };
        }
        self.last_codes = outbuf;
        for (d, &c) in self.back[base..base + 8].iter_mut().zip(outbuf.iter()) {
            *d = if c < 16 { c } else { self.regs[c as usize] & 15 };
        }
        self.gsr = gsr;
        self.gmcff = gmcff;
        self.gpair = gpair;
        self.main_ff = main;
        self.vert_ff = vert;
        self.vblank = vblank;
        self.coll_clr = 0;
    }

    fn add_collisions(&mut self, ss: u8, sb: u8) {
        let ss = if self.coll_clr & 1 != 0 { 0 } else { ss };
        let sb = if self.coll_clr & 2 != 0 { 0 } else { sb };
        if ss != 0 {
            if self.coll_ss == 0 {
                self.irq_flags |= 4;
            }
            self.coll_ss |= ss;
        }
        if sb != 0 {
            if self.coll_sb == 0 {
                self.irq_flags |= 2;
            }
            self.coll_sb |= sb;
        }
    }

    /// Sequencer load: in the vertical border nothing is loaded (the shift
    /// register runs empty, the colour data stays: border-bm-idle).
    #[inline]
    fn load_seq(&mut self, gsr: &mut u8, vblank: bool) {
        if vblank {
            *gsr = 0;
        } else {
            *gsr = self.lat_data;
            self.gvm = self.lat_vm;
            self.gcol = self.lat_col;
        }
    }

    #[inline]
    fn latch(&mut self) {
        if self.g_fetched {
            self.lat_data = self.g_data;
            self.lat_vm = self.g_vm;
            self.lat_col = self.g_col;
        } else {
            // no g-access: no pixel data, the colour data stays (border-bm-idle)
            self.lat_data = 0;
        }
    }
}

impl Snap for Vic {
    fn snap(&mut self, s: &mut Snapper) {
        let mut version = 3u8;
        version.snap(s);
        if s.is_loading() && version != 3 {
            s.fail(c64_common::SnapError::BadData);
            return;
        }
        self.regs.snap(s);
        self.line.snap(s);
        self.cyc.snap(s);
        self.cmp_line.snap(s);
        self.irq_match.snap(s);
        self.irq_flags.snap(s);
        self.vc.snap(s);
        self.vcbase.snap(s);
        self.rc.snap(s);
        self.vmli.snap(s);
        self.display.snap(s);
        self.bad.snap(s);
        self.den_latch.snap(s);
        self.disp_pending.snap(s);
        self.vbuf.snap(s);
        self.cbuf.snap(s);
        self.refresh.snap(s);
        self.ba_low.snap(s);
        self.ba_cnt.snap(s);
        self.g_fetched.snap(s);
        self.g_data.snap(s);
        self.g_vm.snap(s);
        self.g_col.snap(s);
        self.lat_data.snap(s);
        self.lat_vm.snap(s);
        self.lat_col.snap(s);
        self.gsr.snap(s);
        self.gvm.snap(s);
        self.gcol.snap(s);
        self.gmcff.snap(s);
        self.gpair.snap(s);
        self.main_ff.snap(s);
        self.vert_ff.snap(s);
        self.vblank.snap(s);
        self.sp_ptr.snap(s);
        self.sp_mc.snap(s);
        self.sp_mcbase.snap(s);
        self.sp_dma.snap(s);
        self.sp_disp.snap(s);
        self.sp_yff.snap(s);
        self.sp_sr.snap(s);
        self.sp_cnt.snap(s);
        self.sp_cur.snap(s);
        self.sp_active.snap(s);
        self.sp_xff.snap(s);
        self.sp_mcff.snap(s);
        self.coll_ss.snap(s);
        self.coll_sb.snap(s);
        self.coll_ss_pend.snap(s);
        self.coll_sb_pend.snap(s);
        self.coll_clr.snap(s);
        self.lpx.snap(s);
        self.lpy.snap(s);
        self.lp_low.snap(s);
        self.lp_done.snap(s);
        self.last_phi1.snap(s);
        self.last_codes.snap(s);
        self.last_base.snap(s);
        self.rr.snap(s);
        self.gseq.snap(s);
        self.pend_n.snap(s);
        self.pend_at.snap(s);
        self.pend_reg.snap(s);
        self.pend_mask.snap(s);
        self.pend_val.snap(s);
        self.frame_ready.snap(s);
        self.started.snap(s);
        if s.is_loading() {
            // keep invariants even for corrupt input
            self.line %= LINES;
            self.cmp_line %= LINES;
            self.cyc = self.cyc.clamp(1, 63);
            self.vc &= 0x3ff;
            self.vcbase &= 0x3ff;
            self.rc &= 7;
            self.vmli &= 63;
            self.irq_flags &= 0x0f;
            self.regs[0x1a] &= 0x0f;
            for n in 0..8 {
                self.sp_mc[n] &= 63;
                self.sp_mcbase[n] &= 63;
                self.sp_sr[n] &= 0xff_ffff;
                self.sp_cnt[n] = self.sp_cnt[n].min(24);
                if self.sp_cnt[n] == 0 {
                    self.sp_active &= !(1 << n);
                }
            }
            self.gpair &= 3;
            self.last_base = self.last_base.min((FB_W * FB_H - 8) as u32);
            self.pend_n = self.pend_n.min(PEND as u8);
            for c in self.last_codes.iter_mut() {
                if *c >= 16 && !(0x20..=0x2e).contains(c) {
                    *c = 0x20;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
