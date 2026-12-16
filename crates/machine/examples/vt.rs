//! Debug harness: runs one test program natively and dumps the screen.
//! cargo run --release -p c64-machine --example vt -- <prg> [max_cycles] [trace_from trace_len]
use c64_machine::{RomKind, C64};

fn rom(n: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../../roms/open/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let prg = std::fs::read(&a[1]).expect("prg");
    let max: u64 = a.get(2).map_or(50_000_000, |s| s.parse().unwrap());
    let tr_from: u64 = a.get(3).map_or(u64::MAX, |s| s.parse().unwrap());
    let tr_len: u64 = a.get(4).map_or(0, |s| s.parse().unwrap());
    let mut c = C64::new(48000.0);
    c.set_rom(RomKind::Basic, &rom("basic_generic.rom"));
    c.set_rom(RomKind::Kernal, &rom("kernal_generic.rom"));
    c.set_rom(RomKind::Char, &rom("chargen_openroms.rom"));
    c.reset();
    assert!(c.run_prg(&prg));
    let start = c.sys.cycles;
    while c.sys.cycles - start < max {
        let rel = c.sys.cycles - start;
        if rel >= tr_from && rel < tr_from + tr_len && c.cpu.at_instruction_start() {
            let pc = c.cpu.pc;
            let mut rd = |x: u16| c.sys.peek(x);
            let (t, _) = c64_machine::disassemble(&mut rd, pc);
            println!(
                "{rel:>10} {pc:04x} {t:<16} A{:02x} X{:02x} Y{:02x} irq{} nmi{} ras{} cyc{}",
                c.cpu.a, c.cpu.x, c.cpu.y, c.irq_line() as u8, c.nmi_line() as u8,
                c.sys.vic.raster(), c.sys.vic.cycle()
            );
        }
        c.cycle();
        if c.sys.test_exit.is_some() {
            break;
        }
    }
    let ch = |b: u8| match b & 0x7f {
        0 => '@',
        b @ 1..=26 => (b + 64) as char,
        b @ 32..=63 => b as char,
        _ => '.',
    };
    for y in 0..25 {
        let l: String = (0..40).map(|x| ch(c.sys.ram[0x400 + y * 40 + x])).collect();
        println!("|{}", l.trim_end());
    }
    println!("exit {:?} after {} cycles", c.sys.test_exit, c.sys.cycles - start);
}
