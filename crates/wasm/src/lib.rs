//! Rohe C-ABI fuer den Browser, siehe docs/ARCHITECTURE.md.
#![allow(clippy::missing_safety_doc, static_mut_refs)]
use c64_machine::{disassemble, media, poke, RomKind, SidModel, C64};

struct State {
    m: C64,
    text: Vec<u8>,
    data: Vec<u8>,
    status: [u32; 32],
}
static mut STATE: Option<State> = None;

/// WASM laeuft hier einfaedig; es gibt nie zwei Aufrufe gleichzeitig.
fn st() -> &'static mut State {
    unsafe { STATE.as_mut().expect("c64_init fehlt") }
}
unsafe fn sl<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if n == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(p, n)
    }
}

#[no_mangle]
pub extern "C" fn alloc(n: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; n].into_boxed_slice()) as *mut u8
}
#[no_mangle]
pub unsafe extern "C" fn dealloc(p: *mut u8, n: usize) {
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n)))
}
#[no_mangle]
pub extern "C" fn c64_init(rate: f64) {
    unsafe { STATE = Some(State { m: C64::new(rate), text: vec![], data: vec![], status: [0; 32] }) }
}
#[no_mangle]
pub unsafe extern "C" fn c64_set_rom(kind: u32, p: *const u8, n: usize) -> i32 {
    let k = match kind {
        0 => RomKind::Basic,
        1 => RomKind::Kernal,
        2 => RomKind::Char,
        3 => RomKind::Drive,
        _ => return 0,
    };
    st().m.set_rom(k, sl(p, n)) as i32
}
#[no_mangle]
pub extern "C" fn c64_reset() {
    st().m.reset()
}
#[no_mangle]
pub extern "C" fn c64_run_frame() -> i32 {
    st().m.run_frame() as i32
}
#[no_mangle]
pub extern "C" fn c64_run_cycles(n: u32) -> u32 {
    st().m.run_cycles(n)
}
#[no_mangle]
pub extern "C" fn c64_step() {
    st().m.step()
}
#[no_mangle]
pub extern "C" fn c64_frame_ptr() -> *const u8 {
    st().m.sys.vic.framebuffer().as_ptr()
}
#[no_mangle]
pub extern "C" fn c64_audio_ptr() -> *const f32 {
    st().m.sys.sid.samples().as_ptr()
}
#[no_mangle]
pub extern "C" fn c64_audio_len() -> u32 {
    st().m.sys.sid.samples().len() as u32
}
#[no_mangle]
pub extern "C" fn c64_audio_clear() {
    st().m.sys.sid.clear_samples()
}
#[no_mangle]
pub extern "C" fn c64_set_sample_rate(hz: f64) {
    st().m.set_sample_rate(hz)
}
#[no_mangle]
pub extern "C" fn c64_set_sid_model(m: u32) {
    st().m.sys.sid.set_model(if m == 0 { SidModel::Mos6581 } else { SidModel::Mos8580 })
}
#[no_mangle]
pub extern "C" fn c64_key(r: u32, c: u32, d: u32) {
    st().m.key(r as u8, c as u8, d != 0)
}
#[no_mangle]
pub extern "C" fn c64_restore(d: u32) {
    st().m.restore_key(d != 0)
}
#[no_mangle]
pub extern "C" fn c64_joystick(p: u32, b: u32) {
    st().m.joystick(p as u8, b as u8)
}

#[no_mangle]
pub unsafe extern "C" fn c64_media_detect(np: *const u8, nn: usize, p: *const u8, n: usize) -> i32 {
    use media::Kind::*;
    match media::detect(&String::from_utf8_lossy(sl(np, nn)), sl(p, n)) {
        Unknown => 0,
        Prg => 1,
        P00 => 2,
        T64 => 3,
        D64 => 4,
        G64 => 5,
        Crt => 6,
    }
}

fn json_str(o: &mut String, s: &str) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if c < ' ' => o.push(' '),
            c => o.push(c),
        }
    }
    o.push('"');
}

#[no_mangle]
pub unsafe extern "C" fn c64_media_dir(kind: u32, p: *const u8, n: usize) -> i32 {
    let d = sl(p, n);
    let r = match kind {
        4 => media::d64_directory(d),
        3 => media::t64_directory(d).map(|e| (vec![], e)),
        _ => None,
    };
    let Some((name, entries)) = r else { return 0 };
    let mut o = String::from("{\"name\":");
    json_str(&mut o, &media::petscii_to_string(&name));
    o.push_str(",\"entries\":[");
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            o.push(',')
        }
        o.push_str(&format!("{{\"index\":{},\"name\":", e.index));
        json_str(&mut o, &media::petscii_to_string(&e.name));
        let t = ["DEL", "SEQ", "PRG", "USR", "REL"].get(e.kind as usize).copied().unwrap_or("?");
        o.push_str(&format!(",\"type\":\"{t}\",\"blocks\":{}}}", e.blocks));
    }
    o.push_str("]}");
    st().text = o.into_bytes();
    1
}

#[no_mangle]
pub unsafe extern "C" fn c64_media_run(kind: u32, p: *const u8, n: usize, index: u32) -> i32 {
    let d = sl(p, n);
    let prg = match kind {
        1 => Some(d.to_vec()),
        2 => media::p00_prg(d),
        3 => media::t64_file(d, index as usize),
        4 => media::d64_file(d, index as usize),
        _ => None,
    };
    prg.is_some_and(|x| st().m.run_prg(&x)) as i32
}

#[no_mangle]
pub unsafe extern "C" fn c64_disk_insert(p: *const u8, n: usize) -> i32 {
    st().m.insert_disk(sl(p, n)).is_ok() as i32
}
#[no_mangle]
pub extern "C" fn c64_disk_eject() {
    st().m.drive.eject()
}
#[no_mangle]
pub extern "C" fn c64_disk_dirty() -> i32 {
    st().m.drive.dirty() as i32
}
#[no_mangle]
pub extern "C" fn c64_disk_write_protect(on: u32) {
    st().m.drive.set_write_protect(on != 0)
}
#[no_mangle]
pub extern "C" fn c64_disk_export(g64: u32) -> i32 {
    let s = st();
    let r = if g64 != 0 { s.m.drive.export_g64() } else { s.m.drive.export_d64() };
    r.map(|d| s.data = d).is_some() as i32
}
#[no_mangle]
pub unsafe extern "C" fn c64_cart_insert(p: *const u8, n: usize) -> i32 {
    st().m.insert_cart(sl(p, n)) as i32
}
#[no_mangle]
pub extern "C" fn c64_cart_eject() {
    st().m.eject_cart()
}
#[no_mangle]
pub extern "C" fn c64_drive_enable(on: u32) {
    st().m.set_drive_enabled(on != 0)
}
#[no_mangle]
pub extern "C" fn c64_snapshot_save() -> i32 {
    let s = st();
    s.data = s.m.save_state();
    1
}
#[no_mangle]
pub unsafe extern "C" fn c64_snapshot_load(p: *const u8, n: usize) -> i32 {
    st().m.load_state(sl(p, n)).is_ok() as i32
}
#[no_mangle]
pub extern "C" fn c64_text_ptr() -> *const u8 {
    st().text.as_ptr()
}
#[no_mangle]
pub extern "C" fn c64_text_len() -> u32 {
    st().text.len() as u32
}
#[no_mangle]
pub extern "C" fn c64_data_ptr() -> *const u8 {
    st().data.as_ptr()
}
#[no_mangle]
pub extern "C" fn c64_data_len() -> u32 {
    st().data.len() as u32
}
#[no_mangle]
pub extern "C" fn c64_status_ptr() -> *const u32 {
    st().status.as_ptr()
}
#[no_mangle]
pub extern "C" fn c64_status_update() {
    let s = st();
    let (m, c, d) = (&s.m, &s.m.cpu, s.m.drive.cpu());
    let v = [
        c.pc as u32,
        c.a as u32,
        c.x as u32,
        c.y as u32,
        c.s as u32,
        c.p as u32,
        m.sys.vic.raster() as u32,
        m.sys.vic.cycle() as u32,
        m.sys.peek(1) as u32,
        m.irq_line() as u32,
        m.nmi_line() as u32,
        m.sys.vic.ba() as u32,
        m.sys.cycles as u32,
        (m.sys.cycles >> 32) as u32,
        c.at_instruction_start() as u32,
        c.jammed() as u32,
        d.pc as u32,
        d.a as u32,
        d.x as u32,
        d.y as u32,
        d.s as u32,
        d.p as u32,
        m.drive.led() as u32,
        m.drive.motor() as u32,
        m.drive.half_track() as u32,
        m.drive.has_disk() as u32,
        m.drive.has_rom() as u32,
        m.drive_enabled() as u32,
        m.has_cart() as u32,
    ];
    s.status[..v.len()].copy_from_slice(&v);
}

fn peek(space: u32, a: u16) -> u8 {
    let m = &st().m;
    match space {
        0 => m.sys.peek(a),
        1 => m.sys.ram[a as usize],
        _ => m.drive.peek(a),
    }
}
#[no_mangle]
pub extern "C" fn c64_peek(space: u32, a: u32) -> u32 {
    peek(space, a as u16) as u32
}
#[no_mangle]
pub extern "C" fn c64_poke(space: u32, a: u32, v: u32) {
    let y = &mut st().m.sys;
    match space {
        0 => poke(y, a as u16, v as u8),
        1 => y.ram[a as u16 as usize] = v as u8,
        _ => {}
    }
}
#[no_mangle]
pub extern "C" fn c64_disasm(space: u32, a: u32, lines: u32) -> u32 {
    let (mut a, mut o) = (a as u16, String::new());
    for _ in 0..lines.min(1000) {
        let (t, n) = disassemble(&mut |x| peek(space, x), a);
        let n = n.max(1) as u16;
        let b: Vec<String> = (0..n).map(|i| format!("{:02X}", peek(space, a.wrapping_add(i)))).collect();
        o.push_str(&format!("{a:04X}\t{}\t{t}\n", b.join(" ")));
        a = a.wrapping_add(n);
    }
    st().text = o.into_bytes();
    a as u32
}
#[no_mangle]
pub extern "C" fn c64_set_reg(r: u32, v: u32) {
    let c = &mut st().m.cpu;
    let b = v as u8;
    match r {
        0 if c.at_instruction_start() => c.set_pc(v as u16),
        1 => c.a = b,
        2 => c.x = b,
        3 => c.y = b,
        4 => c.s = b,
        5 => c.p = b,
        _ => {}
    }
}
#[no_mangle]
pub extern "C" fn c64_bp_add(a: u32) {
    st().m.bp_add(a as u16)
}
#[no_mangle]
pub extern "C" fn c64_bp_remove(a: u32) {
    st().m.bp_remove(a as u16)
}
#[no_mangle]
pub extern "C" fn c64_bp_clear() {
    st().m.bp_clear()
}
/// Ergebnisregister $D7FF der VICE-Testprogramme, -1 solange nichts geschrieben wurde.
#[no_mangle]
pub extern "C" fn c64_test_exit() -> i32 {
    st().m.sys.test_exit.map_or(-1, |v| v as i32)
}

#[no_mangle]
pub extern "C" fn c64_vic_tune(i: u32, v: u32) {
    st().m.sys.vic.tune[i as usize & 7] = v as u8;
}
