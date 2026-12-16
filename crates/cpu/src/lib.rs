//! c64-cpu: cycle-stepped NMOS 6502/6510 core (also used for the 1541's 6502).
//!
//! Every call to [`Cpu::tick`] performs exactly one bus access (read or write),
//! including all dummy accesses of the real chip, for all 256 opcodes.
//!
//! # Interrupt timing model
//!
//! The machine calls `set_irq`/`set_nmi` before every `tick`, after the other chips
//! have been clocked for the same cycle. The values passed are therefore the line
//! levels during this cycle's phi2, which is when the 6502 samples them. At the end
//! of each `tick` (= phi2 of that cycle) the core:
//!   * runs the NMI edge detector (inactive -> active transition latches an NMI),
//!   * computes `poll = nmi_latched || (irq && !I)` using the I flag as it stands
//!     after this cycle's work.
//!
//! When an instruction completes, the decision to run the interrupt sequence instead
//! of the next opcode fetch uses the `poll` value of the *previous* tick, i.e. the
//! penultimate cycle of the instruction. Consequences that fall out of this:
//!   * an IRQ/NMI must be active in the penultimate cycle to be taken after the
//!     current instruction, otherwise one more instruction runs;
//!   * CLI/SEI/PLP change I in their last cycle, after the poll -> one-instruction delay;
//!   * RTI restores P in its 5th cycle (the penultimate one) -> immediate effect;
//!   * branches: polled before the operand-fetch cycle completes (end of cycle 1) and,
//!     for page-crossing taken branches, also at the end of cycle 3. A taken branch
//!     without page crossing does not poll in cycle 2, delaying recognition by one
//!     instruction;
//!   * the 7-cycle interrupt/BRK/reset sequences do not poll, so at least one
//!     instruction of a handler executes before the next interrupt;
//!   * NMI hijacking: the vector is chosen in cycle 5 of BRK/IRQ (the P push). An NMI
//!     edge detected in cycles 1..4 makes the sequence use $FFFA (B stays as pushed).
//!
//! RDY: `rdy == false` stalls read cycles only; the stalled read is still put on the
//! bus (repeated read, side effects included), write cycles proceed. Interrupt
//! sampling continues at every tick during a stall, so the "penultimate" sample is
//! that of the last tick before the completing tick of the final cycle. If the final
//! cycle is stalled, lines asserted during the stall are therefore recognised right
//! after the stalled instruction.

use c64_common::{impl_snap, Bus};

const FC: u8 = 0x01;
const FZ: u8 = 0x02;
const FI: u8 = 0x04;
const FD: u8 = 0x08;
const FB: u8 = 0x10;
const FU: u8 = 0x20;
const FV: u8 = 0x40;
const FN: u8 = 0x80;

/// "Magic" constant of LXA ($AB), and of ANE ($8B) when RDY stalls its operand fetch.
pub const ANE_MAGIC: u8 = 0xEE;
/// ANE constant in undisturbed cycles on a typical C64 (chip dependent, see `Cpu::ane_magic`).
pub const ANE_MAGIC_C64: u8 = 0xEF;

// ---------------------------------------------------------------------------
// Opcode tables (mnemonics, disassembler addressing modes, execution decode)
// ---------------------------------------------------------------------------

const MNEM: &[u8; 768] = b"\
BRKORAJAMSLONOPORAASLSLOPHPORAASLANCNOPORAASLSLO\
BPLORAJAMSLONOPORAASLSLOCLCORANOPSLONOPORAASLSLO\
JSRANDJAMRLABITANDROLRLAPLPANDROLANCBITANDROLRLA\
BMIANDJAMRLANOPANDROLRLASECANDNOPRLANOPANDROLRLA\
RTIEORJAMSRENOPEORLSRSREPHAEORLSRALRJMPEORLSRSRE\
BVCEORJAMSRENOPEORLSRSRECLIEORNOPSRENOPEORLSRSRE\
RTSADCJAMRRANOPADCRORRRAPLAADCRORARRJMPADCRORRRA\
BVSADCJAMRRANOPADCRORRRASEIADCNOPRRANOPADCRORRRA\
NOPSTANOPSAXSTYSTASTXSAXDEYNOPTXAANESTYSTASTXSAX\
BCCSTAJAMSHASTYSTASTXSAXTYASTATXSTASSHYSTASHXSHA\
LDYLDALDXLAXLDYLDALDXLAXTAYLDATAXLXALDYLDALDXLAX\
BCSLDAJAMLAXLDYLDALDXLAXCLVLDATSXLASLDYLDALDXLAX\
CPYCMPNOPDCPCPYCMPDECDCPINYCMPDEXSBXCPYCMPDECDCP\
BNECMPJAMDCPNOPCMPDECDCPCLDCMPNOPDCPNOPCMPDECDCP\
CPXSBCNOPISCCPXSBCINCISCINXSBCNOPSBCCPXSBCINCISC\
BEQSBCJAMISCNOPSBCINCISCSEDSBCNOPISCNOPSBCINCISC";

// Disassembler / decode addressing modes.
const M_IMP: u8 = 0;
const M_ACC: u8 = 1;
const M_IMM: u8 = 2;
const M_ZP: u8 = 3;
const M_ZPX: u8 = 4;
const M_ZPY: u8 = 5;
const M_ABS: u8 = 6;
const M_ABX: u8 = 7;
const M_ABY: u8 = 8;
const M_IND: u8 = 9;
const M_IZX: u8 = 10;
const M_IZY: u8 = 11;
const M_REL: u8 = 12;

const fn mode_of(op: u8) -> u8 {
    let hi = op >> 5;
    match op & 0x1f {
        0x00 => match hi {
            1 => M_ABS,
            0 | 2 | 3 => M_IMP,
            _ => M_IMM,
        },
        0x02 => {
            if hi >= 4 { M_IMM } else { M_IMP }
        }
        0x01 | 0x03 => M_IZX,
        0x04..=0x07 => M_ZP,
        0x08 => M_IMP,
        0x09 | 0x0b => M_IMM,
        0x0a => {
            if hi < 4 { M_ACC } else { M_IMP }
        }
        0x0c..=0x0f => {
            if op == 0x6c { M_IND } else { M_ABS }
        }
        0x10 => M_REL,
        0x11 | 0x13 => M_IZY,
        0x12 => M_IMP,
        0x14..=0x17 => {
            if (op & 0x02) != 0 && (hi == 4 || hi == 5) { M_ZPY } else { M_ZPX }
        }
        0x18 | 0x1a => M_IMP,
        0x19 | 0x1b => M_ABY,
        _ => {
            if (op & 0x02) != 0 && (hi == 4 || hi == 5) { M_ABY } else { M_ABX }
        }
    }
}

const fn mn(s: &str) -> u32 {
    let s = s.as_bytes();
    ((s[0] as u32) << 16) | ((s[1] as u32) << 8) | s[2] as u32
}
const fn mnem_code(op: usize) -> u32 {
    ((MNEM[op * 3] as u32) << 16) | ((MNEM[op * 3 + 1] as u32) << 8) | MNEM[op * 3 + 2] as u32
}

macro_rules! mnems { ($($n:ident),*) => { $(pub const $n: u32 = mn(stringify!($n));)* } }
#[allow(dead_code)]
mod mnc {
    use super::mn;
    mnems!(ADC, AND, ASL, BCC, BCS, BEQ, BIT, BMI, BNE, BPL, BRK, BVC, BVS, CLC, CLD, CLI, CLV, CMP, CPX, CPY,
        DEC, DEX, DEY, EOR, INC, INX, INY, JMP, JSR, LDA, LDX, LDY, LSR, NOP, ORA, PHA, PHP, PLA, PLP, ROL, ROR,
        RTI, RTS, SBC, SEC, SED, SEI, STA, STX, STY, TAX, TAY, TSX, TXA, TXS, TYA, SLO, RLA, SRE, RRA, SAX, LAX,
        DCP, ISC, ANC, ALR, ARR, ANE, LXA, SBX, SHA, SHX, SHY, TAS, LAS, JAM);
}
use mnc::*;

// Dense operation ids. 0..32 read class, 32..48 write class, 48..64 RMW class,
// 64.. implied-only operations.
const O_ORA: u8 = 0;
const O_AND: u8 = 1;
const O_EOR: u8 = 2;
const O_ADC: u8 = 3;
const O_SBC: u8 = 4;
const O_CMP: u8 = 5;
const O_CPX: u8 = 6;
const O_CPY: u8 = 7;
const O_BIT: u8 = 8;
const O_LDA: u8 = 9;
const O_LDX: u8 = 10;
const O_LDY: u8 = 11;
const O_LAX: u8 = 12;
const O_NOP: u8 = 13;
const O_ANC: u8 = 14;
const O_ALR: u8 = 15;
const O_ARR: u8 = 16;
const O_ANE: u8 = 17;
const O_LXA: u8 = 18;
const O_SBX: u8 = 19;
const O_LAS: u8 = 20;

const O_STA: u8 = 32;
const O_STX: u8 = 33;
const O_STY: u8 = 34;
const O_SAX: u8 = 35;
const O_SHA: u8 = 36;
const O_SHX: u8 = 37;
const O_SHY: u8 = 38;
const O_TAS: u8 = 39;

const O_ASL: u8 = 48;
const O_ROL: u8 = 49;
const O_LSR: u8 = 50;
const O_ROR: u8 = 51;
const O_INC: u8 = 52;
const O_DEC: u8 = 53;
const O_SLO: u8 = 54;
const O_RLA: u8 = 55;
const O_SRE: u8 = 56;
const O_RRA: u8 = 57;
const O_DCP: u8 = 58;
const O_ISC: u8 = 59;

const O_CLC: u8 = 64;
const O_SEC: u8 = 65;
const O_CLI: u8 = 66;
const O_SEI: u8 = 67;
const O_CLV: u8 = 68;
const O_CLD: u8 = 69;
const O_SED: u8 = 70;
const O_TAX: u8 = 71;
const O_TXA: u8 = 72;
const O_TAY: u8 = 73;
const O_TYA: u8 = 74;
const O_TSX: u8 = 75;
const O_TXS: u8 = 76;
const O_INX: u8 = 77;
const O_INY: u8 = 78;
const O_DEX: u8 = 79;
const O_DEY: u8 = 80;
const O_NONE: u8 = 255;

const fn oper_of(m: u32) -> u8 {
    match m {
        ORA => O_ORA, AND => O_AND, EOR => O_EOR, ADC => O_ADC, SBC => O_SBC, CMP => O_CMP, CPX => O_CPX,
        CPY => O_CPY, BIT => O_BIT, LDA => O_LDA, LDX => O_LDX, LDY => O_LDY, LAX => O_LAX, NOP => O_NOP,
        ANC => O_ANC, ALR => O_ALR, ARR => O_ARR, ANE => O_ANE, LXA => O_LXA, SBX => O_SBX, LAS => O_LAS,
        STA => O_STA, STX => O_STX, STY => O_STY, SAX => O_SAX, SHA => O_SHA, SHX => O_SHX, SHY => O_SHY,
        TAS => O_TAS,
        ASL => O_ASL, ROL => O_ROL, LSR => O_LSR, ROR => O_ROR, INC => O_INC, DEC => O_DEC, SLO => O_SLO,
        RLA => O_RLA, SRE => O_SRE, RRA => O_RRA, DCP => O_DCP, ISC => O_ISC,
        CLC => O_CLC, SEC => O_SEC, CLI => O_CLI, SEI => O_SEI, CLV => O_CLV, CLD => O_CLD, SED => O_SED,
        TAX => O_TAX, TXA => O_TXA, TAY => O_TAY, TYA => O_TYA, TSX => O_TSX, TXS => O_TXS, INX => O_INX,
        INY => O_INY, DEX => O_DEX, DEY => O_DEY,
        _ => O_NONE,
    }
}

// Micro-states. Each state performs exactly one bus access.
const S_FETCH: u8 = 0;
const S_IMP: u8 = 1;
const S_IMM: u8 = 2;
const S_ZP: u8 = 3;
const S_ZPX1: u8 = 4;
const S_ZPY1: u8 = 5;
const S_ZPX2: u8 = 6;
const S_ZPY2: u8 = 7;
const S_ABS1: u8 = 8;
const S_ABS2: u8 = 9;
const S_ABX1: u8 = 10;
const S_ABX2: u8 = 11;
const S_ABY1: u8 = 12;
const S_ABY2: u8 = 13;
const S_IZX1: u8 = 14;
const S_IZX2: u8 = 15;
const S_IZX3: u8 = 16;
const S_IZX4: u8 = 17;
const S_IZY1: u8 = 18;
const S_IZY2: u8 = 19;
const S_IZY3: u8 = 20;
// Tails: base + class (0 read, 1 write, 2 rmw).
const S_IDXR: u8 = 21; // unfixed access of an indexed mode
const S_IDXW: u8 = 22;
const S_IDXM: u8 = 23;
const S_R: u8 = 24; // final read + execute
const S_W: u8 = 25; // write
const S_M1: u8 = 26; // rmw read
const S_M2: u8 = 27; // rmw dummy write
const S_M3: u8 = 28; // rmw final write
const S_SHW: u8 = 29; // SHA/SHX/SHY/TAS write
const S_PUSH1: u8 = 30;
const S_PUSH2: u8 = 31;
const S_PULL1: u8 = 32;
const S_PULL2: u8 = 33;
const S_PULL3: u8 = 34;
const S_JSR1: u8 = 35;
const S_JSR2: u8 = 36;
const S_JSR3: u8 = 37;
const S_JSR4: u8 = 38;
const S_JSR5: u8 = 39;
const S_RTS1: u8 = 40;
const S_RTS2: u8 = 41;
const S_RTS3: u8 = 42;
const S_RTS4: u8 = 43;
const S_RTS5: u8 = 44;
const S_RTI1: u8 = 45;
const S_RTI2: u8 = 46;
const S_RTI3: u8 = 47;
const S_RTI4: u8 = 48;
const S_RTI5: u8 = 49;
const S_BRK1: u8 = 50;
const S_INT1: u8 = 51;
const S_STKH: u8 = 52;
const S_STKL: u8 = 53;
const S_STKP: u8 = 54;
const S_VECL: u8 = 55;
const S_VECH: u8 = 56;
const S_JMP1: u8 = 57;
const S_JMP2: u8 = 58;
const S_JMPI1: u8 = 59;
const S_JMPI2: u8 = 60;
const S_JMPI3: u8 = 61;
const S_JMPI4: u8 = 62;
const S_BR1: u8 = 63;
const S_BR2: u8 = 64;
const S_BR3: u8 = 65;
const S_JAM1: u8 = 66;
const S_JAM2: u8 = 67;
const S_JAM3: u8 = 68;
const S_JAM4: u8 = 69;
const S_JAM5: u8 = 70;
const S_RST0: u8 = 71;

const fn build_decode() -> [[u8; 2]; 256] {
    let mut t = [[0u8; 2]; 256];
    let mut i = 0;
    while i < 256 {
        let m = mnem_code(i);
        let o = oper_of(m);
        let st = match mode_of(i as u8) {
            M_IMP | M_ACC => match m {
                BRK => S_BRK1,
                RTI => S_RTI1,
                RTS => S_RTS1,
                PHA | PHP => S_PUSH1,
                PLA | PLP => S_PULL1,
                JAM => S_JAM1,
                _ => S_IMP,
            },
            M_IMM => S_IMM,
            M_ZP => S_ZP,
            M_ZPX => S_ZPX1,
            M_ZPY => S_ZPY1,
            M_ABS => match m {
                JMP => S_JMP1,
                JSR => S_JSR1,
                _ => S_ABS1,
            },
            M_ABX => S_ABX1,
            M_ABY => S_ABY1,
            M_IND => S_JMPI1,
            M_IZX => S_IZX1,
            M_IZY => S_IZY1,
            _ => S_BR1,
        };
        t[i] = [st, o];
        i += 1;
    }
    t
}
static DECODE: [[u8; 2]; 256] = build_decode();

#[inline(always)]
fn class(op: u8) -> u8 {
    (op >= 32) as u8 + (op >= 48) as u8
}

// ---------------------------------------------------------------------------
// CPU
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Cpu {
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub s: u8,
    pub p: u8,
    pub pc: u16,
    /// Opcode of the instruction in progress.
    opcode: u8,
    /// Decoded operation id.
    oper: u8,
    /// Micro-state executed by the next tick.
    state: u8,
    /// Effective address / vector / pointer scratch.
    addr: u16,
    /// Zero-page pointer for indirect modes.
    ptr: u8,
    /// Data latch (low byte scratch, RMW value).
    data: u8,
    /// High byte of the base address of indexed modes (SH* opcodes).
    base_hi: u8,
    /// Indexed address crossed a page.
    crossed: bool,
    /// ANE constant without a stall; a property of the chip, not part of snapshots.
    pub ane_magic: u8,
    /// A stall happened since the opcode fetch or the last address-forming cycle.
    stalled: bool,
    /// RDY stalled the cycle before an SH* write: drop the "& (H+1)".
    sh_drop: bool,
    irq_line: bool,
    nmi_line: bool,
    nmi_old: bool,
    nmi_latch: bool,
    /// Interrupt poll result at the end (phi2) of the last tick.
    poll: bool,
    /// Taken branch: poll result at the end of its first cycle.
    br_poll: bool,
    /// Next fetch is replaced by the interrupt sequence.
    int_pending: bool,
    /// Current 7-cycle sequence is a BRK (B set when pushing P).
    brk: bool,
    /// Current 7-cycle sequence is a reset (stack accesses are reads).
    rst: bool,
    jam: bool,
}

impl_snap!(Cpu {
    a, x, y, s, p, pc, opcode, oper, state, addr, ptr, data, base_hi, crossed, stalled, sh_drop, irq_line,
    nmi_line, nmi_old, nmi_latch, poll, br_poll, int_pending, brk, rst, jam
});

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    /// Power-on state; the reset sequence is started (7 cycles, PC from $FFFC).
    pub fn new() -> Self {
        let mut c = Cpu {
            a: 0,
            x: 0,
            y: 0,
            s: 0,
            p: FU | FI,
            pc: 0,
            opcode: 0,
            oper: O_NONE,
            state: S_RST0,
            addr: 0,
            ptr: 0,
            data: 0,
            base_hi: 0,
            crossed: false,
            ane_magic: ANE_MAGIC_C64,
            stalled: false,
            sh_drop: false,
            irq_line: false,
            nmi_line: false,
            nmi_old: false,
            nmi_latch: false,
            poll: false,
            br_poll: false,
            int_pending: false,
            brk: false,
            rst: true,
            jam: false,
        };
        c.reset();
        c
    }

    /// Starts the 7-cycle reset sequence (3 stack reads with S decrement, vector $FFFC).
    pub fn reset(&mut self) {
        self.state = S_RST0;
        self.rst = true;
        self.brk = false;
        self.jam = false;
        self.int_pending = false;
        self.nmi_latch = false;
        self.poll = false;
        self.stalled = false;
        self.sh_drop = false;
    }

    /// IRQ line level (true = pulled low).
    #[inline]
    pub fn set_irq(&mut self, active: bool) {
        self.irq_line = active;
    }

    /// NMI line level (true = pulled low); the falling edge is detected internally.
    #[inline]
    pub fn set_nmi(&mut self, active: bool) {
        self.nmi_line = active;
    }

    /// SO pin edge: sets V immediately (visible to the next executed cycle).
    #[inline]
    pub fn set_so(&mut self) {
        self.p |= FV;
    }

    /// The next tick fetches an opcode (not an interrupt sequence, not jammed).
    #[inline]
    pub fn at_instruction_start(&self) -> bool {
        self.state == S_FETCH && !self.int_pending
    }

    #[inline]
    pub fn jammed(&self) -> bool {
        self.jam
    }

    /// Only valid at an instruction boundary.
    pub fn set_pc(&mut self, pc: u16) {
        self.pc = pc;
    }

    /// Opcode of the instruction in progress (or last executed).
    pub fn opcode(&self) -> u8 {
        self.opcode
    }

    /// One clock cycle, exactly one bus access.
    #[inline]
    pub fn tick(&mut self, bus: &mut impl Bus, rdy: bool) {
        self.step(bus, rdy);
        // phi2: sample the interrupt inputs.
        if self.nmi_line && !self.nmi_old {
            self.nmi_latch = true;
        }
        self.nmi_old = self.nmi_line;
        self.poll = self.nmi_latch || (self.irq_line && (self.p & FI) == 0);
    }

    #[inline(always)]
    fn nz(&mut self, v: u8) {
        self.p = (self.p & !(FN | FZ)) | (v & FN) | (((v == 0) as u8) << 1);
    }

    #[inline(always)]
    fn set_flag(&mut self, f: u8, on: bool) {
        if on {
            self.p |= f
        } else {
            self.p &= !f
        }
    }

    fn adc(&mut self, v: u8) {
        let c = (self.p & FC) as u16;
        let a = self.a as u16;
        let b = v as u16;
        if self.p & FD == 0 {
            let r = a + b + c;
            self.set_flag(FC, r > 0xff);
            self.set_flag(FV, (!(a ^ b) & (a ^ r) & 0x80) != 0);
            self.a = r as u8;
            let a = self.a;
            self.nz(a);
        } else {
            let mut lo = (a & 0x0f) + (b & 0x0f) + c;
            let mut hi = (a & 0xf0) + (b & 0xf0);
            if lo > 9 {
                lo += 6;
            }
            if lo > 0x0f {
                hi += 0x10;
            }
            self.set_flag(FZ, ((a + b + c) & 0xff) == 0);
            self.set_flag(FN, hi & 0x80 != 0);
            self.set_flag(FV, (!(a ^ b) & (a ^ hi) & 0x80) != 0);
            if hi > 0x90 {
                hi += 0x60;
            }
            self.set_flag(FC, hi > 0xff);
            self.a = ((hi & 0xf0) | (lo & 0x0f)) as u8;
        }
    }

    fn sbc(&mut self, v: u8) {
        let borrow = (1 - (self.p & FC)) as i16;
        let a = self.a as i16;
        let b = v as i16;
        let r = a - b - borrow;
        let r8 = r as u8;
        self.set_flag(FC, r >= 0);
        self.set_flag(FV, ((a ^ b) & (a ^ r) & 0x80) != 0);
        self.nz(r8);
        if self.p & FD == 0 {
            self.a = r8;
        } else {
            let mut lo = (a & 0x0f) - (b & 0x0f) - borrow;
            let mut hi = (a >> 4) - (b >> 4);
            if lo < 0 {
                lo -= 6;
                hi -= 1;
            }
            if hi < 0 {
                hi -= 6;
            }
            self.a = (((hi & 0x0f) << 4) | (lo & 0x0f)) as u8;
        }
    }

    #[inline(always)]
    fn cmp(&mut self, r: u8, v: u8) {
        let d = r.wrapping_sub(v);
        self.set_flag(FC, r >= v);
        self.nz(d);
    }

    fn arr(&mut self, v: u8) {
        let and = self.a & v;
        let c = self.p & FC;
        let t = (and >> 1) | (c << 7);
        if self.p & FD == 0 {
            self.a = t;
            self.nz(t);
            self.set_flag(FC, t & 0x40 != 0);
            self.set_flag(FV, ((t >> 6) ^ (t >> 5)) & 1 != 0);
        } else {
            let mut r = t;
            self.set_flag(FN, c != 0);
            self.set_flag(FZ, t == 0);
            self.set_flag(FV, ((t ^ and) & 0x40) != 0);
            if (and & 0x0f) + (and & 0x01) > 5 {
                r = (r & 0xf0) | (r.wrapping_add(6) & 0x0f);
            }
            if (and & 0xf0) as u16 + (and & 0x10) as u16 > 0x50 {
                r = r.wrapping_add(0x60);
                self.p |= FC;
            } else {
                self.p &= !FC;
            }
            self.a = r;
        }
    }

    #[inline(always)]
    fn exec_read(&mut self, op: u8, v: u8) {
        match op {
            O_ORA => {
                self.a |= v;
                self.nz(self.a)
            }
            O_AND => {
                self.a &= v;
                self.nz(self.a)
            }
            O_EOR => {
                self.a ^= v;
                self.nz(self.a)
            }
            O_ADC => self.adc(v),
            O_SBC => self.sbc(v),
            O_CMP => self.cmp(self.a, v),
            O_CPX => self.cmp(self.x, v),
            O_CPY => self.cmp(self.y, v),
            O_BIT => {
                self.p = (self.p & !(FN | FV | FZ)) | (v & (FN | FV)) | ((((self.a & v) == 0) as u8) << 1);
            }
            O_LDA => {
                self.a = v;
                self.nz(v)
            }
            O_LDX => {
                self.x = v;
                self.nz(v)
            }
            O_LDY => {
                self.y = v;
                self.nz(v)
            }
            O_LAX => {
                self.a = v;
                self.x = v;
                self.nz(v)
            }
            O_ANC => {
                self.a &= v;
                self.nz(self.a);
                let n = self.a & FN != 0;
                self.set_flag(FC, n);
            }
            O_ALR => {
                let t = self.a & v;
                self.set_flag(FC, t & 1 != 0);
                self.a = t >> 1;
                self.nz(self.a);
            }
            O_ARR => self.arr(v),
            O_ANE => {
                let magic = if self.stalled { self.ane_magic & ANE_MAGIC } else { self.ane_magic };
                self.a = (self.a | magic) & self.x & v;
                self.nz(self.a);
            }
            O_LXA => {
                let t = (self.a | ANE_MAGIC) & v;
                self.a = t;
                self.x = t;
                self.nz(t);
            }
            O_SBX => {
                let t = self.a & self.x;
                self.set_flag(FC, t >= v);
                self.x = t.wrapping_sub(v);
                self.nz(self.x);
            }
            O_LAS => {
                let t = v & self.s;
                self.a = t;
                self.x = t;
                self.s = t;
                self.nz(t);
            }
            _ => {} // NOP
        }
    }

    #[inline(always)]
    fn rmw(&mut self, op: u8, v: u8) -> u8 {
        match op {
            O_ASL | O_SLO => {
                self.set_flag(FC, v & 0x80 != 0);
                let r = v << 1;
                self.nz(r);
                if op == O_SLO {
                    self.a |= r;
                    self.nz(self.a);
                }
                r
            }
            O_ROL | O_RLA => {
                let r = (v << 1) | (self.p & FC);
                self.set_flag(FC, v & 0x80 != 0);
                self.nz(r);
                if op == O_RLA {
                    self.a &= r;
                    self.nz(self.a);
                }
                r
            }
            O_LSR | O_SRE => {
                self.set_flag(FC, v & 1 != 0);
                let r = v >> 1;
                self.nz(r);
                if op == O_SRE {
                    self.a ^= r;
                    self.nz(self.a);
                }
                r
            }
            O_ROR | O_RRA => {
                let r = (v >> 1) | ((self.p & FC) << 7);
                self.set_flag(FC, v & 1 != 0);
                self.nz(r);
                if op == O_RRA {
                    self.adc(r);
                }
                r
            }
            O_INC => {
                let r = v.wrapping_add(1);
                self.nz(r);
                r
            }
            O_DEC => {
                let r = v.wrapping_sub(1);
                self.nz(r);
                r
            }
            O_DCP => {
                let r = v.wrapping_sub(1);
                self.cmp(self.a, r);
                r
            }
            _ => {
                // ISC
                let r = v.wrapping_add(1);
                self.sbc(r);
                r
            }
        }
    }

    #[inline(always)]
    fn exec_imp(&mut self, op: u8) {
        match op {
            O_CLC => self.p &= !FC,
            O_SEC => self.p |= FC,
            O_CLI => self.p &= !FI,
            O_SEI => self.p |= FI,
            O_CLV => self.p &= !FV,
            O_CLD => self.p &= !FD,
            O_SED => self.p |= FD,
            O_TAX => {
                self.x = self.a;
                self.nz(self.x)
            }
            O_TXA => {
                self.a = self.x;
                self.nz(self.a)
            }
            O_TAY => {
                self.y = self.a;
                self.nz(self.y)
            }
            O_TYA => {
                self.a = self.y;
                self.nz(self.a)
            }
            O_TSX => {
                self.x = self.s;
                self.nz(self.x)
            }
            O_TXS => self.s = self.x,
            O_INX => {
                self.x = self.x.wrapping_add(1);
                self.nz(self.x)
            }
            O_INY => {
                self.y = self.y.wrapping_add(1);
                self.nz(self.y)
            }
            O_DEX => {
                self.x = self.x.wrapping_sub(1);
                self.nz(self.x)
            }
            O_DEY => {
                self.y = self.y.wrapping_sub(1);
                self.nz(self.y)
            }
            O_ASL..=O_ROR => {
                let a = self.a;
                self.a = self.rmw(op, a);
            }
            _ => {} // NOP
        }
    }

    #[inline(always)]
    fn store_val(&self, op: u8) -> u8 {
        match op {
            O_STA => self.a,
            O_STX => self.x,
            O_STY => self.y,
            _ => self.a & self.x, // SAX
        }
    }

    #[inline(always)]
    fn step<B: Bus>(&mut self, bus: &mut B, rdy: bool) {
        // Read with RDY handling: a stalled read is still placed on the bus, the
        // cycle is then repeated on the next tick without any state change.
        macro_rules! rd {
            ($e:expr) => {{
                let a: u16 = $e;
                if !rdy {
                    bus.read(a);
                    self.stalled = true;
                    return;
                }
                bus.read(a)
            }};
        }
        macro_rules! done {
            () => {{
                self.state = S_FETCH;
                self.int_pending = self.poll;
            }};
        }
        let pc = self.pc;
        match self.state {
            S_FETCH => {
                if self.int_pending {
                    rd!(pc);
                    self.brk = false;
                    self.state = S_INT1;
                } else {
                    let op = rd!(pc);
                    self.pc = pc.wrapping_add(1);
                    self.opcode = op;
                    self.stalled = false;
                    let d = DECODE[op as usize];
                    self.state = d[0];
                    self.oper = d[1];
                }
            }
            S_IMP => {
                rd!(pc);
                self.exec_imp(self.oper);
                done!();
            }
            S_IMM => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.exec_read(self.oper, v);
                done!();
            }
            S_ZP => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.addr = v as u16;
                self.state = S_R + class(self.oper);
            }
            S_ZPX1 | S_ZPY1 => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.addr = v as u16;
                self.state += 2;
            }
            S_ZPX2 | S_ZPY2 => {
                rd!(self.addr);
                let i = if self.state == S_ZPX2 { self.x } else { self.y };
                self.addr = (self.addr as u8).wrapping_add(i) as u16;
                self.state = S_R + class(self.oper);
            }
            S_ABS1 | S_ABX1 | S_ABY1 => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.data = v;
                self.state += 1;
            }
            S_ABS2 => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.addr = ((v as u16) << 8) | self.data as u16;
                self.state = S_R + class(self.oper);
            }
            S_ABX2 | S_ABY2 => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                let i = if self.state == S_ABX2 { self.x } else { self.y };
                self.index(v, i);
            }
            S_IZX1 | S_IZY1 => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.ptr = v;
                self.state += 1;
            }
            S_IZX2 => {
                rd!(self.ptr as u16);
                self.ptr = self.ptr.wrapping_add(self.x);
                self.state = S_IZX3;
            }
            S_IZX3 => {
                self.data = rd!(self.ptr as u16);
                self.state = S_IZX4;
            }
            S_IZX4 => {
                let v = rd!(self.ptr.wrapping_add(1) as u16);
                self.addr = ((v as u16) << 8) | self.data as u16;
                self.state = S_R + class(self.oper);
            }
            S_IZY2 => {
                self.data = rd!(self.ptr as u16);
                self.state = S_IZY3;
            }
            S_IZY3 => {
                let v = rd!(self.ptr.wrapping_add(1) as u16);
                self.index(v, self.y);
            }
            S_IDXR => {
                let v = rd!(self.addr);
                if self.crossed {
                    self.addr = self.addr.wrapping_add(0x100);
                    self.state = S_R;
                } else {
                    self.exec_read(self.oper, v);
                    done!();
                }
            }
            S_IDXW => {
                rd!(self.addr);
                self.sh_drop = self.stalled;
                if self.crossed {
                    self.addr = self.addr.wrapping_add(0x100);
                }
                self.state = if self.oper >= O_SHA { S_SHW } else { S_W };
            }
            S_IDXM => {
                rd!(self.addr);
                if self.crossed {
                    self.addr = self.addr.wrapping_add(0x100);
                }
                self.state = S_M1;
            }
            S_R => {
                let v = rd!(self.addr);
                self.exec_read(self.oper, v);
                done!();
            }
            S_W => {
                bus.write(self.addr, self.store_val(self.oper));
                done!();
            }
            S_M1 => {
                self.data = rd!(self.addr);
                self.state = S_M2;
            }
            S_M2 => {
                bus.write(self.addr, self.data);
                self.data = self.rmw(self.oper, self.data);
                self.state = S_M3;
            }
            S_M3 => {
                bus.write(self.addr, self.data);
                done!();
            }
            S_SHW => {
                let base = match self.oper {
                    O_SHA => self.a & self.x,
                    O_SHX => self.x,
                    O_SHY => self.y,
                    _ => {
                        self.s = self.a & self.x;
                        self.s
                    }
                };
                // A stall drops the "& (H+1)" from the value only, never from the address.
                let masked = base & self.base_hi.wrapping_add(1);
                let v = if self.sh_drop { base } else { masked };
                if self.crossed {
                    self.addr = ((masked as u16) << 8) | (self.addr & 0xff);
                }
                bus.write(self.addr, v);
                done!();
            }
            S_PUSH1 | S_PULL1 | S_RTS1 | S_RTI1 => {
                rd!(pc);
                self.state += 1;
            }
            S_PUSH2 => {
                let v = if self.opcode == 0x48 { self.a } else { self.p | FB | FU };
                bus.write(0x100 | self.s as u16, v);
                self.s = self.s.wrapping_sub(1);
                done!();
            }
            S_PULL2 | S_RTS2 | S_RTI2 => {
                rd!(0x100 | self.s as u16);
                self.s = self.s.wrapping_add(1);
                self.state += 1;
            }
            S_PULL3 => {
                let v = rd!(0x100 | self.s as u16);
                if self.opcode == 0x68 {
                    self.a = v;
                    self.nz(v);
                } else {
                    self.p = (v & !FB) | FU;
                }
                done!();
            }
            S_JSR1 => {
                self.data = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.state = S_JSR2;
            }
            S_JSR2 => {
                rd!(0x100 | self.s as u16);
                self.state = S_JSR3;
            }
            S_JSR3 => {
                bus.write(0x100 | self.s as u16, (pc >> 8) as u8);
                self.s = self.s.wrapping_sub(1);
                self.state = S_JSR4;
            }
            S_JSR4 => {
                bus.write(0x100 | self.s as u16, pc as u8);
                self.s = self.s.wrapping_sub(1);
                self.state = S_JSR5;
            }
            S_JSR5 => {
                let v = rd!(pc);
                self.pc = ((v as u16) << 8) | self.data as u16;
                done!();
            }
            S_RTS3 => {
                self.data = rd!(0x100 | self.s as u16);
                self.s = self.s.wrapping_add(1);
                self.state = S_RTS4;
            }
            S_RTS4 => {
                let v = rd!(0x100 | self.s as u16);
                self.pc = ((v as u16) << 8) | self.data as u16;
                self.state = S_RTS5;
            }
            S_RTS5 => {
                rd!(pc);
                self.pc = pc.wrapping_add(1);
                done!();
            }
            S_RTI3 => {
                let v = rd!(0x100 | self.s as u16);
                self.p = (v & !FB) | FU;
                self.s = self.s.wrapping_add(1);
                self.state = S_RTI4;
            }
            S_RTI4 => {
                self.data = rd!(0x100 | self.s as u16);
                self.s = self.s.wrapping_add(1);
                self.state = S_RTI5;
            }
            S_RTI5 => {
                let v = rd!(0x100 | self.s as u16);
                self.pc = ((v as u16) << 8) | self.data as u16;
                done!();
            }
            S_BRK1 => {
                rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.brk = true;
                self.state = S_STKH;
            }
            S_RST0 => {
                rd!(pc);
                self.state = S_INT1;
            }
            S_INT1 => {
                rd!(pc);
                self.state = S_STKH;
            }
            S_STKH | S_STKL | S_STKP => {
                let a = 0x100 | self.s as u16;
                if self.state == S_STKP {
                    // Vector selection happens here (NMI hijacking of BRK/IRQ).
                    self.addr = if self.rst {
                        0xfffc
                    } else if self.nmi_latch {
                        self.nmi_latch = false;
                        0xfffa
                    } else {
                        0xfffe
                    };
                }
                if self.rst {
                    rd!(a);
                } else {
                    let v = match self.state {
                        S_STKH => (pc >> 8) as u8,
                        S_STKL => pc as u8,
                        _ => (self.p & !FB) | FU | if self.brk { FB } else { 0 },
                    };
                    bus.write(a, v);
                }
                self.s = self.s.wrapping_sub(1);
                self.state += 1;
            }
            S_VECL => {
                self.data = rd!(self.addr);
                self.p |= FI;
                self.state = S_VECH;
            }
            S_VECH => {
                let v = rd!(self.addr.wrapping_add(1));
                self.pc = ((v as u16) << 8) | self.data as u16;
                self.rst = false;
                self.brk = false;
                self.state = S_FETCH;
                self.int_pending = false; // the sequence itself does not poll
            }
            S_JMP1 => {
                self.data = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.state = S_JMP2;
            }
            S_JMP2 => {
                let v = rd!(pc);
                self.pc = ((v as u16) << 8) | self.data as u16;
                done!();
            }
            S_JMPI1 => {
                self.data = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.state = S_JMPI2;
            }
            S_JMPI2 => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                self.addr = ((v as u16) << 8) | self.data as u16;
                self.state = S_JMPI3;
            }
            S_JMPI3 => {
                self.data = rd!(self.addr);
                self.state = S_JMPI4;
            }
            S_JMPI4 => {
                let v = rd!((self.addr & 0xff00) | (self.addr.wrapping_add(1) & 0x00ff));
                self.pc = ((v as u16) << 8) | self.data as u16;
                done!();
            }
            S_BR1 => {
                let v = rd!(pc);
                self.pc = pc.wrapping_add(1);
                let op = self.opcode;
                let flag = [FN, FV, FC, FZ][(op >> 6) as usize];
                if ((self.p & flag) != 0) == ((op & 0x20) != 0) {
                    self.data = v;
                    self.br_poll = self.poll;
                    self.state = S_BR2;
                } else {
                    done!();
                }
            }
            S_BR2 => {
                rd!(pc);
                let t = pc.wrapping_add(self.data as i8 as u16);
                if (t ^ pc) & 0xff00 == 0 {
                    self.pc = t;
                    self.state = S_FETCH;
                    self.int_pending = self.br_poll;
                } else {
                    self.pc = (pc & 0xff00) | (t & 0x00ff);
                    self.addr = t;
                    self.state = S_BR3;
                }
            }
            S_BR3 => {
                rd!(pc);
                self.pc = self.addr;
                self.state = S_FETCH;
                self.int_pending = self.br_poll || self.poll;
            }
            S_JAM1 => {
                rd!(pc);
                self.jam = true;
                self.state = S_JAM2;
            }
            S_JAM2 | S_JAM5 => {
                rd!(0xffff);
                if self.state == S_JAM2 {
                    self.state = S_JAM3;
                }
            }
            S_JAM3 | S_JAM4 => {
                rd!(0xfffe);
                self.state += 1;
            }
            _ => unreachable!(),
        }
    }

    /// Indexed address formation (abs,X / abs,Y / (zp),Y): `hi` just fetched,
    /// low byte in `data`.
    #[inline(always)]
    fn index(&mut self, hi: u8, i: u8) {
        let (lo, c) = self.data.overflowing_add(i);
        self.base_hi = hi;
        self.crossed = c;
        self.addr = ((hi as u16) << 8) | lo as u16;
        self.stalled = false;
        self.state = S_IDXR + class(self.oper);
    }
}

// ---------------------------------------------------------------------------
// Disassembler
// ---------------------------------------------------------------------------

fn is_illegal(op: u8) -> bool {
    let m = mnem_code(op as usize);
    matches!(
        m,
        SLO | RLA | SRE | RRA | SAX | LAX | DCP | ISC | ANC | ALR | ARR | ANE | LXA | SBX | SHA | SHX | SHY | TAS
            | LAS | JAM
    ) || (m == NOP && op != 0xea)
        || op == 0xeb
}

/// Disassembles one instruction. Returns the text (e.g. `LDA $1234,X`, illegal
/// opcodes prefixed with `*`) and the instruction length in bytes.
pub fn disassemble(read: &mut dyn FnMut(u16) -> u8, addr: u16) -> (String, u8) {
    let op = read(addr);
    let m = &MNEM[op as usize * 3..op as usize * 3 + 3];
    let mut s = String::with_capacity(16);
    if is_illegal(op) {
        s.push('*');
    }
    s.push_str(core::str::from_utf8(m).unwrap_or("???"));
    let b1 = read(addr.wrapping_add(1));
    let mode = mode_of(op);
    let len: u8 = match mode {
        M_IMP | M_ACC => 1,
        M_ABS | M_ABX | M_ABY | M_IND => 3,
        _ => 2,
    };
    let w = if len == 3 { ((read(addr.wrapping_add(2)) as u16) << 8) | b1 as u16 } else { 0 };
    let operand = match mode {
        M_IMP => String::new(),
        M_ACC => " A".to_string(),
        M_IMM => format!(" #${:02X}", b1),
        M_ZP => format!(" ${:02X}", b1),
        M_ZPX => format!(" ${:02X},X", b1),
        M_ZPY => format!(" ${:02X},Y", b1),
        M_ABS => format!(" ${:04X}", w),
        M_ABX => format!(" ${:04X},X", w),
        M_ABY => format!(" ${:04X},Y", w),
        M_IND => format!(" (${:04X})", w),
        M_IZX => format!(" (${:02X},X)", b1),
        M_IZY => format!(" (${:02X}),Y", b1),
        _ => format!(" ${:04X}", addr.wrapping_add(2).wrapping_add(b1 as i8 as u16)),
    };
    s.push_str(&operand);
    (s, len)
}
