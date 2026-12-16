//! Interrupt timing, RDY, branch delay, NMI hijacking, snapshots, disassembler.

use c64_common::{Bus, Snap, Snapper};
use c64_cpu::{disassemble, Cpu};

const PROG: u16 = 0x0200;
const IRQ_H: u16 = 0x0800;
const NMI_H: u16 = 0x0900;

struct Ram {
    m: Vec<u8>,
    log: Vec<(u16, u8, bool)>,
}
impl Bus for Ram {
    fn read(&mut self, a: u16) -> u8 {
        let v = self.m[a as usize];
        self.log.push((a, v, false));
        v
    }
    fn write(&mut self, a: u16, v: u8) {
        self.m[a as usize] = v;
        self.log.push((a, v, true));
    }
}

struct M {
    cpu: Cpu,
    bus: Ram,
}

impl M {
    /// Resets, runs the reset sequence and leaves the CPU at PROG with I clear, S=$FF.
    fn new(prog: &[u8]) -> M {
        let mut m = vec![0xea; 0x10000]; // NOP everywhere
        m[0xfffc] = PROG as u8;
        m[0xfffd] = (PROG >> 8) as u8;
        m[0xfffe] = IRQ_H as u8;
        m[0xffff] = (IRQ_H >> 8) as u8;
        m[0xfffa] = NMI_H as u8;
        m[0xfffb] = (NMI_H >> 8) as u8;
        m[PROG as usize..PROG as usize + prog.len()].copy_from_slice(prog);
        let mut cpu = Cpu::new();
        let mut bus = Ram { m, log: vec![] };
        for _ in 0..7 {
            assert!(!cpu.at_instruction_start());
            cpu.tick(&mut bus, true);
        }
        assert!(cpu.at_instruction_start());
        assert_eq!(cpu.pc, PROG);
        assert_eq!(cpu.s, 0xfd);
        assert!(cpu.p & 0x04 != 0);
        cpu.p = 0x20;
        cpu.s = 0xff;
        bus.log.clear();
        M { cpu, bus }
    }
    fn tick(&mut self, irq: bool, nmi: bool, rdy: bool) {
        self.cpu.set_irq(irq);
        self.cpu.set_nmi(nmi);
        let n = self.bus.log.len();
        self.cpu.tick(&mut self.bus, rdy);
        assert_eq!(self.bus.log.len(), n + 1, "exactly one bus access per tick");
    }
    /// Runs with the line functions until the handler at `h` is entered; returns
    /// (tick count, pushed return address, pushed P).
    fn run_to(&mut self, h: u16, irq: impl Fn(usize) -> bool, nmi: impl Fn(usize) -> bool) -> (usize, u16, u8) {
        for t in 0..200 {
            if self.cpu.at_instruction_start() && self.cpu.pc == h {
                let s = self.cpu.s as usize + 0x100;
                let ret = self.bus.m[s + 2] as u16 | (self.bus.m[s + 3] as u16) << 8;
                return (t, ret, self.bus.m[s + 1]);
            }
            self.tick(irq(t), nmi(t), true);
        }
        panic!("handler {h:04x} not reached");
    }
}

/// Return address pushed by an IRQ whose line becomes active at tick `from`.
fn irq_ret(prog: &[u8], p: u8, from: usize) -> u16 {
    let mut m = M::new(prog);
    m.cpu.p = p;
    m.run_to(IRQ_H, |t| t >= from, |_| false).1
}

#[test]
fn reset_sequence() {
    let mut m = M::new(&[]);
    m.cpu.reset();
    for _ in 0..7 {
        m.tick(false, false, true);
    }
    assert!(m.bus.log.iter().all(|x| !x.2), "reset performs no writes");
    assert_eq!(&m.bus.log[2..5].iter().map(|x| x.0).collect::<Vec<_>>(), &[0x1ff, 0x1fe, 0x1fd]);
    assert_eq!(m.bus.log[5].0, 0xfffc);
    assert_eq!(m.bus.log[6].0, 0xfffd);
    assert_eq!(m.cpu.pc, PROG);
}

#[test]
fn irq_polled_in_penultimate_cycle() {
    // NOP (ticks 0,1), NOP (ticks 2,3)
    assert_eq!(irq_ret(&[0xea, 0xea], 0x20, 0), 0x201);
    assert_eq!(irq_ret(&[0xea, 0xea], 0x20, 1), 0x202);
    // LDA abs: ticks 0..3, penultimate = tick 2
    assert_eq!(irq_ret(&[0xad, 0x00, 0x10], 0x20, 2), 0x203);
    assert_eq!(irq_ret(&[0xad, 0x00, 0x10], 0x20, 3), 0x204);
}

#[test]
fn irq_sequence_is_seven_cycles_with_b_clear() {
    let mut m = M::new(&[0xea]);
    let (t, ret, p) = m.run_to(IRQ_H, |_| true, |_| false);
    assert_eq!(t, 2 + 7);
    assert_eq!(ret, 0x201);
    assert_eq!(p & 0x30, 0x20);
    assert!(m.cpu.p & 0x04 != 0);
    let w: Vec<_> = m.bus.log[2..9].iter().map(|x| (x.0, x.2)).collect();
    assert_eq!(
        w,
        vec![(0x201, false), (0x201, false), (0x1ff, true), (0x1fe, true), (0x1fd, true), (0xfffe, false), (0xffff, false)]
    );
}

#[test]
fn cli_sei_plp_delay_rti_immediate() {
    // CLI: the instruction after CLI executes before the IRQ.
    assert_eq!(irq_ret(&[0x58, 0xea, 0xea], 0x24, 0), 0x202);
    // SEI: IRQ pending during SEI is still taken right after it.
    assert_eq!(irq_ret(&[0x78, 0xea, 0xea], 0x20, 0), 0x201);
    // PLP clearing I: delayed by one instruction.
    {
        let mut m = M::new(&[0x28, 0xea, 0xea]);
        m.cpu.p = 0x24;
        m.cpu.s = 0xfe;
        m.bus.m[0x1ff] = 0x20;
        assert_eq!(m.run_to(IRQ_H, |_| true, |_| false).1, 0x202);
    }
    // PLP setting I: IRQ still taken right after it.
    {
        let mut m = M::new(&[0x28, 0xea, 0xea]);
        m.cpu.p = 0x20;
        m.cpu.s = 0xfe;
        m.bus.m[0x1ff] = 0x24;
        assert_eq!(m.run_to(IRQ_H, |_| true, |_| false).1, 0x201);
    }
    // RTI restoring I=0: taken immediately, before the instruction at the return address.
    {
        let mut m = M::new(&[0x40]);
        m.cpu.p = 0x24;
        m.cpu.s = 0xfc;
        m.bus.m[0x1fd] = 0x20;
        m.bus.m[0x1fe] = 0x00;
        m.bus.m[0x1ff] = 0x30;
        let (t, ret, _) = m.run_to(IRQ_H, |_| true, |_| false);
        assert_eq!(ret, 0x3000);
        assert_eq!(t, 6 + 7);
    }
}

#[test]
fn branch_interrupt_delay() {
    // not taken (Z=1 for BNE): normal, 2 cycles
    assert_eq!(irq_ret(&[0xd0, 0x00, 0xea, 0xea], 0x22, 0), 0x202);
    assert_eq!(irq_ret(&[0xd0, 0x00, 0xea, 0xea], 0x22, 1), 0x203);
    // taken, no page cross (3 cycles): only the end of cycle 1 counts
    assert_eq!(irq_ret(&[0xd0, 0x00, 0xea, 0xea], 0x20, 0), 0x202);
    assert_eq!(irq_ret(&[0xd0, 0x00, 0xea, 0xea], 0x20, 1), 0x203, "IRQ in cycle 2 delayed");
    assert_eq!(irq_ret(&[0xd0, 0x00, 0xea, 0xea], 0x20, 2), 0x203);
    // taken, page cross (4 cycles): polled at the end of cycles 1 and 3
    let mut prog = vec![0xea; 0x100];
    prog[0xfd] = 0xd0; // $02FD BNE +1 -> $0300
    prog[0xfe] = 0x01;
    let run = |from: usize| {
        let mut m = M::new(&prog);
        m.cpu.pc = 0x2fd;
        m.run_to(IRQ_H, |t| t >= from, |_| false).1
    };
    assert_eq!(run(0), 0x300);
    assert_eq!(run(1), 0x300);
    assert_eq!(run(2), 0x300);
    assert_eq!(run(3), 0x301);
}

#[test]
fn nmi_edge_triggered() {
    // NMI held active: exactly one NMI; a one-tick pulse is latched.
    let mut m = M::new(&[0xea; 32]);
    let (_, ret, _) = m.run_to(NMI_H, |_| false, |_| true);
    assert_eq!(ret, 0x201);
    m.cpu.pc = PROG; // handler: we just keep running NOPs at PROG
    for _ in 0..40 {
        m.tick(false, true, true);
        assert_ne!(m.cpu.pc, NMI_H);
    }
    let mut m = M::new(&[0xea; 32]);
    let (_, ret, _) = m.run_to(NMI_H, |_| false, |t| t == 3);
    assert_eq!(ret, 0x203);
    // NMI is not masked by I
    let mut m = M::new(&[0xea; 32]);
    m.cpu.p = 0x24;
    assert_eq!(m.run_to(NMI_H, |_| false, |_| true).1, 0x201);
}

#[test]
fn nmi_hijacks_brk() {
    for at in 0..8 {
        let mut m = M::new(&[0x00, 0xff]);
        m.bus.m[IRQ_H as usize] = 0xea;
        let mut seen = vec![];
        for t in 0..30 {
            if m.cpu.at_instruction_start() {
                seen.push(m.cpu.pc);
            }
            m.tick(false, t >= at, true);
        }
        // cycles 1..4 of BRK (ticks 0..3): NMI vector used, B set on stack.
        if at <= 3 {
            assert_eq!(seen[1], NMI_H, "hijack at {at}");
            assert_eq!(m.bus.m[0x1fd] & 0x10, 0x10);
            assert_eq!(seen[2], NMI_H + 1);
        } else {
            assert_eq!(seen[1], IRQ_H, "no hijack at {at}");
            // one handler instruction runs, then NMI.
            assert_eq!(seen[2], NMI_H, "NMI after first handler instruction ({at})");
            assert_eq!(m.bus.m[0x1fb], (IRQ_H + 1) as u8);
        }
    }
}

#[test]
fn nmi_hijacks_irq() {
    for at in 0..12usize {
        let mut m = M::new(&[0xea; 8]);
        // IRQ active from tick 0 -> sequence occupies ticks 2..8.
        let mut seen = vec![];
        for t in 0..30 {
            if m.cpu.at_instruction_start() {
                seen.push(m.cpu.pc);
            }
            m.tick(t < 4, t >= 2 + at, true);
        }
        if at <= 3 {
            assert_eq!(seen[1], NMI_H, "hijack at {at}");
            assert_eq!(m.bus.m[0x1fd] & 0x10, 0, "B clear");
        } else {
            assert_eq!(seen[1], IRQ_H, "no hijack at {at}");
        }
    }
}

#[test]
fn rdy_stalls_reads_only() {
    // STA $10 ; INC $11
    let mut m = M::new(&[0x85, 0x10, 0xe6, 0x11]);
    m.cpu.a = 0x42;
    m.bus.m[0x11] = 7;
    m.tick(false, false, false);
    m.tick(false, false, false);
    assert_eq!(m.bus.log, vec![(0x200, 0x85, false), (0x200, 0x85, false)], "stalled read repeated");
    m.tick(false, false, true);
    m.tick(false, false, true);
    m.tick(false, false, false); // write cycle proceeds
    assert_eq!(m.bus.m[0x10], 0x42);
    assert!(m.cpu.at_instruction_start());
    m.bus.log.clear();
    for _ in 0..3 {
        m.tick(false, false, true);
    }
    m.tick(false, false, false); // dummy write
    m.tick(false, false, false); // final write
    m.tick(false, false, false); // next fetch: stalled
    assert_eq!(m.bus.m[0x11], 8);
    assert_eq!(
        m.bus.log,
        vec![
            (0x202, 0xe6, false),
            (0x203, 0x11, false),
            (0x11, 7, false),
            (0x11, 7, true),
            (0x11, 8, true),
            (0x204, 0xea, false)
        ]
    );
    assert!(m.cpu.at_instruction_start());
}

#[test]
fn rdy_stall_lengthens_instruction() {
    let mut m = M::new(&[0xad, 0x34, 0x12]);
    m.bus.m[0x1234] = 0x99;
    let pattern = [true, true, false, false, false, true, true];
    for &r in &pattern {
        m.tick(false, false, r);
    }
    assert_eq!(m.cpu.a, 0x99);
    assert!(m.cpu.at_instruction_start());
    assert_eq!(m.bus.log[2..6], [(0x202, 0x12, false); 4]);
    assert_eq!(m.bus.log[6], (0x1234, 0x99, false));
}

#[test]
fn rdy_stall_does_not_hide_interrupt() {
    // IRQ arrives while the final read of LDA abs is stalled -> taken after LDA.
    let mut m = M::new(&[0xad, 0x34, 0x12, 0xea]);
    for t in 0..10 {
        m.tick(t >= 5, false, !(3..8).contains(&t));
    }
    let (_, ret, _) = m.run_to(IRQ_H, |_| true, |_| false);
    assert_eq!(ret, 0x203);
}

#[test]
fn sha_and_h_plus_1_dropped_by_rdy() {
    // SHA $12F0,Y (9F) with Y=5: A&X&(H+1) normally
    let run = |stall: bool| {
        let mut m = M::new(&[0x9f, 0xf0, 0x12]);
        m.cpu.a = 0xff;
        m.cpu.x = 0xff;
        m.cpu.y = 0x05;
        for t in 0..20 {
            m.tick(false, false, !(stall && (3..5).contains(&t)));
            if m.cpu.at_instruction_start() {
                break;
            }
        }
        (m.bus.m[0x12f5], m.bus.log.last().copied().unwrap())
    };
    assert_eq!(run(false).0, 0x13);
    assert_eq!(run(true).0, 0xff);
    assert_eq!(run(true).1, (0x12f5, 0xff, true));
}

#[test]
fn snapshot_mid_instruction() {
    let prog = [0xa9, 0x05, 0x69, 0x37, 0xee, 0x00, 0x10, 0xd0, 0xf9, 0x6c, 0x00, 0x02];
    let mut m = M::new(&prog);
    let lines = |t: usize| (t % 37 < 2, t % 53 == 0);
    for t in 0..103 {
        let (i, n) = lines(t);
        m.tick(i, n, t % 11 != 3);
    }
    let mut buf = vec![];
    m.cpu.snap(&mut Snapper::save(&mut buf));
    let mut c2 = Cpu::new();
    let mut s = Snapper::load(&buf);
    c2.snap(&mut s);
    assert_eq!(s.finish(), Ok(()));
    let mut b2 = Ram { m: m.bus.m.clone(), log: vec![] };
    m.bus.log.clear();
    for t in 103..2000 {
        let (i, n) = lines(t);
        m.tick(i, n, t % 11 != 3);
        c2.set_irq(i);
        c2.set_nmi(n);
        c2.tick(&mut b2, t % 11 != 3);
    }
    assert_eq!(m.bus.log, b2.log);
    assert_eq!((m.cpu.a, m.cpu.x, m.cpu.y, m.cpu.s, m.cpu.p, m.cpu.pc), (c2.a, c2.x, c2.y, c2.s, c2.p, c2.pc));
}

#[test]
fn set_so_sets_v() {
    let mut m = M::new(&[0x50, 0xfe, 0xea]); // BVC *
    for _ in 0..10 {
        m.tick(false, false, true);
    }
    assert_eq!(m.cpu.pc & 0xfff0, 0x200);
    m.cpu.set_so();
    for _ in 0..6 {
        m.tick(false, false, true);
    }
    assert!(m.cpu.pc >= 0x202);
}

#[test]
fn jam_halts_until_reset() {
    let mut m = M::new(&[0x02]);
    for t in 0..50 {
        m.tick(t > 5, t > 7, true);
    }
    assert!(m.cpu.jammed());
    assert!(!m.cpu.at_instruction_start());
    assert_eq!(m.cpu.pc, 0x201);
    m.cpu.reset();
    for _ in 0..7 {
        m.tick(false, false, true);
    }
    assert!(!m.cpu.jammed());
    assert!(m.cpu.at_instruction_start());
    assert_eq!(m.cpu.pc, PROG);
}

#[test]
fn disassembler() {
    let mem = [0xbd, 0x34, 0x12, 0xa3, 0x10, 0xd0, 0xfe, 0x6c, 0x00, 0x03, 0x0a, 0xeb, 0x01, 0x91, 0x20, 0x02];
    let mut rd = |a: u16| mem[(a as usize) % mem.len()];
    let mut out = vec![];
    let mut a = 0u16;
    while (a as usize) < mem.len() {
        let (s, l) = disassemble(&mut rd, a);
        out.push(s);
        a += l as u16;
    }
    assert_eq!(out, ["LDA $1234,X", "*LAX ($10,X)", "BNE $0005", "JMP ($0300)", "ASL A", "*SBC #$01", "STA ($20),Y", "*JAM"]);
}
