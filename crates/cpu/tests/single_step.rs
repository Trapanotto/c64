//! Runs the SingleStepTests (65x02, 6502 v1) subset in testdata/cpu/*.json and checks
//! every bus cycle, final registers and RAM.

use c64_common::Bus;
use c64_cpu::Cpu;
use std::path::PathBuf;

// ---------------------------------------------------------------- tiny JSON parser
#[derive(Debug)]
enum J {
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
    Lit,
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> P<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && (self.b[self.i] as char).is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn val(&mut self) -> J {
        self.ws();
        match self.b[self.i] {
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.b[self.i] == b'}' {
                        self.i += 1;
                        break;
                    }
                    let k = match self.val() {
                        J::Str(s) => s,
                        o => panic!("bad key {o:?}"),
                    };
                    self.ws();
                    assert_eq!(self.b[self.i], b':');
                    self.i += 1;
                    let x = self.val();
                    v.push((k, x));
                    self.ws();
                    if self.b[self.i] == b',' {
                        self.i += 1;
                    }
                }
                J::Obj(v)
            }
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.b[self.i] == b']' {
                        self.i += 1;
                        break;
                    }
                    v.push(self.val());
                    self.ws();
                    if self.b[self.i] == b',' {
                        self.i += 1;
                    }
                }
                J::Arr(v)
            }
            b'"' => {
                self.i += 1;
                let mut s = String::new();
                while self.b[self.i] != b'"' {
                    if self.b[self.i] == b'\\' {
                        self.i += 1;
                    }
                    s.push(self.b[self.i] as char);
                    self.i += 1;
                }
                self.i += 1;
                J::Str(s)
            }
            b't' | b'f' | b'n' => {
                while self.i < self.b.len() && self.b[self.i].is_ascii_alphabetic() {
                    self.i += 1;
                }
                J::Lit
            }
            _ => {
                let st = self.i;
                while self.i < self.b.len() && matches!(self.b[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.i += 1;
                }
                J::Num(std::str::from_utf8(&self.b[st..self.i]).unwrap().parse().unwrap())
            }
        }
    }
}

impl J {
    fn get(&self, k: &str) -> &J {
        match self {
            J::Obj(v) => &v.iter().find(|(n, _)| n == k).unwrap_or_else(|| panic!("missing {k}")).1,
            _ => panic!("not an object"),
        }
    }
    fn n(&self) -> u32 {
        match self {
            J::Num(n) => *n as u32,
            _ => panic!("not a number"),
        }
    }
    fn arr(&self) -> &[J] {
        match self {
            J::Arr(v) => v,
            _ => panic!("not an array"),
        }
    }
    fn s(&self) -> &str {
        match self {
            J::Str(s) => s,
            _ => panic!("not a string"),
        }
    }
}

// ---------------------------------------------------------------- test bus
struct TBus {
    mem: Vec<u8>,
    log: Vec<(u16, u8, bool)>,
}

impl Bus for TBus {
    fn read(&mut self, addr: u16) -> u8 {
        let v = self.mem[addr as usize];
        self.log.push((addr, v, false));
        v
    }
    fn write(&mut self, addr: u16, val: u8) {
        self.mem[addr as usize] = val;
        self.log.push((addr, val, true));
    }
}

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/cpu")
}

fn run_case(case: &J, bus: &mut TBus) -> Result<(), String> {
    let ini = case.get("initial");
    let fin = case.get("final");
    let exp: Vec<(u16, u8, bool)> = case
        .get("cycles")
        .arr()
        .iter()
        .map(|c| {
            let c = c.arr();
            (c[0].n() as u16, c[1].n() as u8, c[2].s() == "write")
        })
        .collect();
    let mut cpu = Cpu::new();
    cpu.ane_magic = 0xEE; // constant of the chip the reference data models
    // finish the reset sequence on a zeroed bus
    for v in bus.mem.iter_mut() {
        *v = 0;
    }
    for _ in 0..7 {
        cpu.tick(bus, true);
    }
    assert!(cpu.at_instruction_start());
    for r in ini.get("ram").arr() {
        let r = r.arr();
        bus.mem[r[0].n() as usize] = r[1].n() as u8;
    }
    cpu.set_pc(ini.get("pc").n() as u16);
    cpu.s = ini.get("s").n() as u8;
    cpu.a = ini.get("a").n() as u8;
    cpu.x = ini.get("x").n() as u8;
    cpu.y = ini.get("y").n() as u8;
    cpu.p = ini.get("p").n() as u8;
    bus.log.clear();
    let opcode = bus.mem[cpu.pc as usize];
    let is_jam = matches!(opcode & 0x1f, 0x02 | 0x12) && opcode & 0xe0 < 0x80 || matches!(opcode, 0x92 | 0xb2 | 0xd2 | 0xf2);
    let mut errs = Vec::new();
    for i in 0..exp.len() {
        let before = bus.log.len();
        cpu.tick(bus, true);
        if bus.log.len() != before + 1 {
            errs.push(format!("cycle {i}: {} bus accesses", bus.log.len() - before));
            break;
        }
        if !is_jam && i + 1 < exp.len() && cpu.at_instruction_start() {
            errs.push(format!("instruction ended early after {} cycles", i + 1));
            break;
        }
    }
    for (i, e) in exp.iter().enumerate() {
        let g = bus.log.get(i).copied();
        if g != Some(*e) {
            errs.push(format!("cycle {i}: expected {e:04x?} got {g:04x?}"));
        }
    }
    if is_jam {
        if !cpu.jammed() {
            errs.push("not jammed".into());
        }
    } else if !cpu.at_instruction_start() {
        errs.push(format!("instruction not finished after {} cycles", exp.len()));
    }
    let chk = |errs: &mut Vec<String>, n: &str, got: u32| {
        let e = fin.get(n).n();
        if e != got {
            errs.push(format!("{n}: expected {e:02x} got {got:02x}"));
        }
    };
    chk(&mut errs, "pc", cpu.pc as u32);
    chk(&mut errs, "s", cpu.s as u32);
    chk(&mut errs, "a", cpu.a as u32);
    chk(&mut errs, "x", cpu.x as u32);
    chk(&mut errs, "y", cpu.y as u32);
    chk(&mut errs, "p", cpu.p as u32);
    for r in fin.get("ram").arr() {
        let r = r.arr();
        let (a, v) = (r[0].n() as usize, r[1].n() as u8);
        if bus.mem[a] != v {
            errs.push(format!("ram[{a:04x}]: expected {v:02x} got {:02x}", bus.mem[a]));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

#[test]
fn single_step_tests() {
    let dir = data_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        eprintln!("SKIPPED: SingleStepTests data not found in {} (run node tools/fetch-cpu-tests.mjs)", dir.display());
        return;
    };
    let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    files.sort();
    if files.is_empty() {
        eprintln!("SKIPPED: no SingleStepTests data in {}", dir.display());
        return;
    }
    let mut bus = TBus { mem: vec![0; 0x10000], log: Vec::with_capacity(64) };
    let (mut total, mut failed) = (0usize, 0usize);
    let mut bad_files = Vec::new();
    for f in &files {
        let text = std::fs::read(f).unwrap();
        let mut p = P { b: &text, i: 0 };
        let cases = p.val();
        let mut ffail = 0;
        for case in cases.arr() {
            total += 1;
            if let Err(e) = run_case(case, &mut bus) {
                if ffail < 3 {
                    eprintln!("{} [{}]: {e}", f.file_name().unwrap().to_string_lossy(), case.get("name").s());
                }
                ffail += 1;
            }
        }
        if ffail > 0 {
            bad_files.push(format!("{}:{ffail}", f.file_stem().unwrap().to_string_lossy()));
        }
        failed += ffail;
    }
    eprintln!("SingleStepTests: {} files, {total} cases, {failed} failed {bad_files:?}", files.len());
    assert_eq!(failed, 0, "failing files: {bad_files:?}");
}
