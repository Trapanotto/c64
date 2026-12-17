//! Debug harness: runs one test program natively and dumps the screen.
//! cargo run --release -p c64-machine --example vt -- <prg> [max_cycles] [trace_from trace_len]
use c64_machine::{RomKind, C64};

/// Original ROMs from roms/user/ if present, otherwise the free replacements.
fn rom(user: &str, open: &str) -> Vec<u8> {
    let d = format!("{}/../../roms", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(format!("{d}/user/{user}")).or_else(|_| std::fs::read(format!("{d}/open/{open}"))).unwrap()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let prg = std::fs::read(&a[1]).expect("prg");
    let max: u64 = a.get(2).map_or(50_000_000, |s| s.parse().unwrap());
    let tr_from: u64 = a.get(3).map_or(u64::MAX, |s| s.parse().unwrap());
    let tr_len: u64 = a.get(4).map_or(0, |s| s.parse().unwrap());
    let mut c = C64::new(48000.0);
    c.set_rom(RomKind::Basic, &rom("basic.rom", "basic_generic.rom"));
    c.set_rom(RomKind::Kernal, &rom("kernal.rom", "kernal_generic.rom"));
    c.set_rom(RomKind::Char, &rom("chargen.rom", "chargen_openroms.rom"));
    c.reset();
    assert!(c.run_prg(&prg));
    // PATCH=addr:val,addr:val (hex): debugging only, poked once after loading
    let mut patches: Vec<(usize, u8)> = vec![];
    if let Ok(pv) = std::env::var("PATCH") {
        for x in pv.split(',') {
            let (a, v) = x.split_once(':').unwrap();
            patches.push((usize::from_str_radix(a, 16).unwrap(), u8::from_str_radix(v, 16).unwrap()));
        }
    }
    let start = c.sys.cycles;
    let mut patched = false;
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
        if !patched && c.sys.ram[0x277] == 0 && c.sys.cycles - start > 1000 {
            for &(a, v) in &patches { c.sys.ram[a] = v; }
            patched = true;
        }
        c.cycle();
        if std::env::var("CIATRACE").is_ok() && rel >= tr_from && rel < tr_from + tr_len {
            let (a, b) = (&c.sys.cia1, &c.sys.cia2);
            macro_rules! r { ($x:expr, $i:expr) => { $x.peek($i, 0xff, 0xff) }; }
            println!(
                "{:>10} pc{:04x} cia1 ta{:02x}{:02x} tb{:02x}{:02x} icr{:02x} cr{:02x}/{:02x} | cia2 ta{:02x}{:02x} tb{:02x}{:02x} icr{:02x} cr{:02x}/{:02x} irq{} nmi{}",
                rel + 1, c.cpu.pc, r!(a, 5), r!(a, 4), r!(a, 7), r!(a, 6), r!(a, 13), r!(a, 14), r!(a, 15),
                r!(b, 5), r!(b, 4), r!(b, 7), r!(b, 6), r!(b, 13), r!(b, 14), r!(b, 15), c.irq_line() as u8, c.nmi_line() as u8
            );
        }
        if c.sys.test_exit.is_some() {
            break;
        }
    }
    let ch = |b: u8| match if b & 0x80 != 0 && (1..=26).contains(&(b & 0x7f)) { b & 0x7f | 0x40 } else { b & 0x7f } {
        0 => '@',
        b @ 1..=26 => (b + 64) as char,
        b @ 0x41..=0x5a => (b + 32) as char, // reversed letters in lower case
        b @ 32..=63 => b as char,
        _ => '.',
    };
    for y in 0..25 {
        let l: String = (0..40).map(|x| ch(c.sys.ram[0x400 + y * 40 + x])).collect();
        let red: String = (0..40).map(|x| if c.sys.peek(0xd800 + (y * 40 + x) as u16) & 15 == 2 { 'X' } else { ' ' }).collect();
        println!("|{:<40}|{}", l, red.trim_end());
    }
    if let Ok(d) = std::env::var("DUMP") {
        // DUMP=addr,len (hex): write RAM to dump.bin
        let v: Vec<usize> = d.split(',').map(|x| usize::from_str_radix(x, 16).unwrap()).collect();
        std::fs::write("dump.bin", &c.sys.ram[v[0]..v[0] + v[1]]).unwrap();
    }
    println!("exit {:?} after {} cycles", c.sys.test_exit, c.sys.cycles - start);
}
