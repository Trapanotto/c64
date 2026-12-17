use c64_machine::{RomKind, C64};

fn rom(n: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../../roms/open/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
fn machine() -> C64 {
    let mut c = C64::new(48000.0);
    assert!(c.set_rom(RomKind::Basic, &rom("basic_generic.rom")));
    assert!(c.set_rom(RomKind::Kernal, &rom("kernal_generic.rom")));
    assert!(c.set_rom(RomKind::Char, &rom("chargen_openroms.rom")));
    c.reset();
    c
}
fn screen(c: &C64) -> String {
    let ch = |b: u8| match b & 0x7f {
        0 => '@',
        b @ 1..=26 => (b + 64) as char,
        b @ 32..=63 => b as char,
        _ => '.',
    };
    (0..25)
        .map(|y| (0..40).map(|x| ch(c.sys.ram[0x400 + y * 40 + x])).collect::<String>().trim_end().to_string() + "\n")
        .collect()
}
/// Eigenes Mini-ROM ab $E000, ohne KERNAL.
fn bare(code: &[u8]) -> C64 {
    let mut c = C64::new(48000.0);
    let mut k = vec![0xea; 0x2000];
    k[..code.len()].copy_from_slice(code);
    k[0x1ffc..0x1ffe].copy_from_slice(&[0x00, 0xe0]);
    assert!(c.set_rom(RomKind::Kernal, &k));
    c.reset();
    c
}

#[test]
fn boots_to_ready() {
    let mut c = machine();
    for _ in 0..200 {
        c.run_frame();
    }
    let s = screen(&c);
    println!("{s}");
    assert!(s.contains("READY."), "{s}");
}

#[test]
fn types_on_keyboard() {
    let mut c = machine();
    for _ in 0..200 {
        c.run_frame();
    }
    // Shift+/ ergibt ?, dann 7, dann RETURN
    for keys in [&[(1u8, 7u8), (6, 7)][..], &[(3, 0)], &[(0, 1)]] {
        for &(r, k) in keys {
            c.key(r, k, true)
        }
        for _ in 0..4 {
            c.run_frame();
        }
        for &(r, k) in keys {
            c.key(r, k, false)
        }
        for _ in 0..4 {
            c.run_frame();
        }
    }
    for _ in 0..10 {
        c.run_frame();
    }
    let s = screen(&c);
    // Das freie BASIC kann PRINT mit Ausdruck nicht; geprueft wird die Eingabe und dass RETURN ankam.
    assert!(s.lines().any(|l| l.trim() == "?7"), "{s}");
    assert!(s.matches("READY.").count() == 2, "{s}");
}

#[test]
fn runs_basic_and_sys_prg() {
    // 10 POKE53280,2
    let prg = [
        0x01, 0x08, 0x0e, 0x08, 0x0a, 0x00, 0x97, b'5', b'3', b'2', b'8', b'0', b',', b'2', 0x00, 0x00, 0x00,
    ];
    let mut c = machine();
    assert!(c.run_prg(&prg));
    for _ in 0..50 {
        c.run_frame();
    }
    assert_eq!(c.sys.peek(0xd020) & 0xf, 2, "{}", screen(&c));
    let mut c = machine();
    assert!(c.run_prg(&[0x00, 0xc0, 0xa9, 0x05, 0x8d, 0x20, 0xd0, 0x60]));
    for _ in 0..50 {
        c.run_frame();
    }
    assert_eq!(c.sys.peek(0xd020) & 0xf, 5, "{}", screen(&c));
}

#[test]
fn frame_is_19656_cycles() {
    let mut c = machine();
    c.run_frame();
    let a = c.sys.cycles;
    c.run_frame();
    assert_eq!(c.sys.cycles - a, 312 * 63);
}

#[test]
fn state_roundtrip_is_exact() {
    let mut a = machine();
    for _ in 0..60 {
        a.run_frame();
    }
    a.run_cycles(7777);
    let st = a.save_state();
    let mut b = machine();
    b.load_state(&st).unwrap();
    for _ in 0..30 {
        a.run_frame();
        b.run_frame();
    }
    assert!(a.save_state() == b.save_state());
    assert!(a.sys.vic.framebuffer() == b.sys.vic.framebuffer());
    let before = b.save_state();
    assert!(b.load_state(&st[..st.len() / 2]).is_err());
    assert!(b.save_state() == before, "Fehlgeschlagenes Laden darf nichts aendern");
}

#[test]
fn badlines_steal_cpu_time() {
    // Zaehlt INC-Durchlaeufe pro Bild, einmal mit und einmal ohne Anzeige.
    let run = |d011: u8| {
        let mut c = bare(&[
            0xa9, 0x37, 0x85, 0x01, 0xa9, 0x2f, 0x85, 0x00, // erst $01, sonst blendet sich das ROM aus
            0xa9, d011, 0x8d, 0x11, 0xd0,
            0xe6, 0x02, 0xd0, 0xfc, 0xe6, 0x03, 0x4c, 0x0d, 0xe0,
        ]);
        for _ in 0..3 {
            c.run_frame();
        }
        let n = |c: &C64| c.sys.ram[2] as u32 | (c.sys.ram[3] as u32) << 8;
        let a = n(&c);
        for _ in 0..20 {
            c.run_frame();
        }
        (n(&c).wrapping_sub(a) & 0xffff) as f64 / 20.0
    };
    let (off, on) = (run(0x0b), run(0x1b));
    let lost = 1.0 - on / off;
    // 25 Badlines zu 40 bis 43 Zyklen von 19656
    assert!((0.0505..0.0555).contains(&lost), "{off} {on} {lost}");
}

#[test]
fn breakpoints_and_step() {
    let mut c = bare(&[0xa2, 0x00, 0xe8, 0xe8, 0x4c, 0x02, 0xe0]);
    c.bp_add(0xe003);
    assert!(!c.run_frame());
    assert_eq!((c.cpu.pc, c.cpu.x), (0xe003, 1));
    assert!(!c.run_frame());
    assert_eq!((c.cpu.pc, c.cpu.x), (0xe003, 3));
    c.step();
    assert_eq!((c.cpu.pc, c.cpu.x), (0xe004, 4));
    c.bp_clear();
    assert!(c.run_frame());
}

#[test]
#[ignore]
fn speed() {
    let mut c = machine();
    for _ in 0..150 {
        c.run_frame();
    }
    let t = std::time::Instant::now();
    for _ in 0..500 {
        c.run_frame();
        c.sys.sid.clear_samples();
    }
    println!("{:.1}x Echtzeit", 500.0 / 50.125 / t.elapsed().as_secs_f64());
}

/// CIA-Timer misst Zyklen zwischen zwei Lesezugriffen: LDA abs + STA zp + LDA abs = 4+3+4, Abstand 7.
#[test]
fn cia_timer_measures_instruction_cycles() {
    let mut c = bare(&[
        0xa9, 0x37, 0x85, 0x01, 0xa9, 0x2f, 0x85, 0x00, // Port
        0xa9, 0x0b, 0x8d, 0x11, 0xd0, // Bild aus, keine Badlines
        0xa9, 0xff, 0x8d, 0x04, 0xdc, 0x8d, 0x05, 0xdc, 0xa9, 0x11, 0x8d, 0x0e, 0xdc, // Timer A frei laufend
        0xad, 0x04, 0xdc, 0x85, 0x10, 0xad, 0x04, 0xdc, 0x85, 0x11, 0x4c, 0x24, 0xe0,
    ]);
    c.run_cycles(200);
    assert_eq!(c.sys.ram[0x10].wrapping_sub(c.sys.ram[0x11]), 7);
}

/// Raster-IRQ in Zeile 100: der Handler beginnt 7 bis 14 Zyklen nach Zeilenanfang (NOP-Schleife mit JMP).
#[test]
fn raster_irq_latency() {
    let mut code = vec![
        0xa9, 0x37, 0x85, 0x01, 0xa9, 0x2f, 0x85, 0x00, 0xa2, 0xff, 0x9a, // Port, Stack
        0xa9, 0x64, 0x8d, 0x12, 0xd0, 0xa9, 0x0b, 0x8d, 0x11, 0xd0, 0xa9, 0x01, 0x8d, 0x1a, 0xd0, 0x8d, 0x19, 0xd0, 0x58,
        0xea, 0xea, 0xea, 0x4c, 0x1e, 0xe0,
    ];
    code.resize(0x80, 0xea);
    code.extend([0xee, 0x19, 0xd0, 0x40]); // $E080: INC $D019 quittiert, RTI
    let mut c = C64::new(48000.0);
    let mut k = vec![0xea; 0x2000];
    k[..code.len()].copy_from_slice(&code);
    k[0x1ffc..0x2000].copy_from_slice(&[0x00, 0xe0, 0x80, 0xe0]);
    assert!(c.set_rom(RomKind::Kernal, &k));
    c.reset();
    c.bp_add(0xe080);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..30 {
        while c.run_frame() {}
        assert_eq!(c.sys.vic.raster(), 100);
        seen.insert(c.sys.vic.cycle());
    }
    println!("Handlerbeginn nach Zyklus {seen:?}");
    assert!(seen.iter().all(|&x| (8..=14).contains(&x)), "{seen:?}");
}

/// Serieller Bus in beide Richtungen: das Laufwerk spiegelt CLK auf DATA (eigenes Mini-ROM).
#[test]
fn iec_bus_reaches_drive_and_back() {
    let mut c = bare(&[
        0xa9, 0x37, 0x85, 0x01, 0xa9, 0x2f, 0x85, 0x00, 0xa9, 0x07, 0x8d, 0x00, 0xdd, 0xa9, 0x3f, 0x8d, 0x02, 0xdd,
        0xa2, 0x00, 0xca, 0xd0, 0xfd, 0xad, 0x00, 0xdd, 0x85, 0x20, // CLK frei
        0xa9, 0x17, 0x8d, 0x00, 0xdd, 0xca, 0xd0, 0xfd, 0xad, 0x00, 0xdd, 0x85, 0x21, // CLK gezogen
        0x4c, 0x29, 0xe0,
    ]);
    let mut d = vec![0xea; 0x4000];
    let code = [
        0xa9, 0x1a, 0x8d, 0x02, 0x18, 0xad, 0x00, 0x18, 0x85, 0x10, 0x29, 0x04, 0x4a, 0x8d, 0x00, 0x18, 0x4c, 0x05, 0xc0,
    ];
    d[..code.len()].copy_from_slice(&code);
    d[0x3ffc..0x3ffe].copy_from_slice(&[0x00, 0xc0]);
    assert!(c.set_rom(RomKind::Drive, &d));
    c.reset();
    c.run_cycles(5000);
    assert_eq!(c.sys.ram[0x20] & 0xc0, 0xc0, "beide Leitungen frei");
    assert_eq!(c.sys.ram[0x21] & 0xc0, 0x00, "CLK vom C64, DATA vom Laufwerk gezogen");
    assert_eq!(c.drive.peek(0x10) & 0x04, 0x04);
}

/// Jeder Zyklus ist ein gueltiger Speicherpunkt, auch mitten in einer Instruktion.
#[test]
fn state_loads_at_every_cycle() {
    let mut a = machine();
    for warmup in [0u32, 1_000_000, 2_500_000] {
        a.run_cycles(warmup);
        for i in 0..400 {
            let st = a.save_state();
            let r = a.load_state(&st);
            assert!(r.is_ok(), "nach {warmup}+{i}: {r:?}, Instruktionsgrenze {}", a.cpu.at_instruction_start());
            assert!(a.save_state() == st, "nach {warmup}+{i}");
            a.run_cycles(1);
        }
    }
}

/// Viele Spiele lesen den Joystick, waehrend der Port auf Ausgang steht ($FF schreiben, dann lesen).
#[test]
fn joystick_is_visible_on_output_pins() {
    let mut c = bare(&[
        0xa9, 0x37, 0x85, 0x01, 0xa9, 0x2f, 0x85, 0x00, // Port
        0xa9, 0xff, 0x8d, 0x02, 0xdc, 0x8d, 0x00, 0xdc, 0xa9, 0x00, 0x8d, 0x03, 0xdc, // PA Ausgang, PB Eingang
        0xad, 0x00, 0xdc, 0x85, 0x10, 0xad, 0x01, 0xdc, 0x85, 0x11, 0x4c, 0x15, 0xe0,
    ]);
    for bits in [0u8, 1, 2, 4, 8, 16, 9] {
        c.joystick(2, bits);
        c.joystick(1, 0);
        c.run_cycles(200);
        assert_eq!((c.sys.ram[0x10], c.sys.ram[0x11]), (!bits, 0xff), "Port 2, {bits}");
        c.joystick(2, 0);
        c.joystick(1, bits);
        c.run_cycles(200);
        assert_eq!((c.sys.ram[0x10], c.sys.ram[0x11]), (0xff, !bits), "Port 1, {bits}");
    }
}

/// Ein C64-Schreibzugriff auf $DD00 in Zyklus n erreicht die 1541 erst in den Laufwerkstakten des
/// naechsten C64-Zyklus (wie in VICE, wo das Laufwerk vor dem Zugriff bis Takt n nachgezogen wird).
/// Sonst kommen schnelle 2-Bit-Uebertragungen (viavarious-Rahmen) gelegentlich zu frueh.
#[test]
fn iec_write_reaches_drive_one_cycle_later() {
    // DDR setzen: ATN (Bit 3) wird Ausgang mit 0 = frei; vorher (Eingang) gilt ATN als gezogen.
    let mut c = bare(&[0xa9, 0x00, 0x8d, 0x00, 0xdd, 0xa9, 0x3f, 0x8d, 0x02, 0xdd, 0x4c, 0x0a, 0xe0]);
    assert!(c.set_rom(RomKind::Drive, &vec![0xea; 0x4000]));
    c.reset();
    let atn_at_drive = |c: &C64| c.drive.via1().pb_in & 0x80 != 0;
    let mut n = 0;
    while c.sys.cia2.pa_out() & 8 != 0 {
        assert!(atn_at_drive(&c));
        c.run_cycles(1);
        n += 1;
        assert!(n < 100);
    }
    // In dem Zyklus, in dem der C64 ATN loslaesst, sieht das Laufwerk noch ATN gezogen.
    assert!(atn_at_drive(&c));
    c.run_cycles(1);
    assert!(!atn_at_drive(&c));
}

/// Spielstände einer älteren Formatversion werden abgelehnt, der laufende Zustand bleibt unverändert.
#[test]
fn older_state_version_is_rejected() {
    let mut c = bare(&[0xe6, 0x10, 0x4c, 0x00, 0xe0]);
    c.run_cycles(1000);
    let now = c.save_state();
    let mut old = now.clone();
    let n = std::mem::size_of_val(&c64_machine::SNAP_MAGIC);
    old[n..n + 2].copy_from_slice(&1u16.to_le_bytes());
    assert!(c.load_state(&old).is_err());
    assert!(c.save_state() == now);
    assert!(c.load_state(&now).is_ok());
}
