use super::*;

#[derive(Clone)]
struct Mem {
    ram: Vec<u8>,
    col: Vec<u8>,
    creads: u32,
}

impl Mem {
    fn new() -> Self {
        Mem { ram: vec![0; 0x4000], col: vec![0; 0x400], creads: 0 }
    }
}

impl VicMem for Mem {
    fn vic_read(&mut self, a: u16) -> u8 {
        self.ram[(a & 0x3fff) as usize]
    }
    fn color_read(&mut self, a: u16) -> u8 {
        self.creads += 1;
        self.col[(a & 0x3ff) as usize]
    }
}

const BORDER: u8 = 14;
const BG: u8 = 6;

/// Text screen at $0400, charset at $1000, char 1 = $81 pattern, colour 1.
fn text_setup() -> (Vic, Mem) {
    let mut v = Vic::new();
    let mut m = Mem::new();
    for i in 0..1000 {
        m.ram[0x400 + i] = 1;
        m.col[i] = 1;
    }
    for r in 0..8 {
        m.ram[0x1008 + r] = 0x81;
    }
    v.write(0x11, 0x1b);
    v.write(0x16, 0x08);
    v.write(0x18, 0x14);
    v.write(0x20, BORDER);
    v.write(0x21, BG);
    (v, m)
}

fn run_to(v: &mut Vic, m: &mut Mem, line: u16, cycle: u8) {
    let mut guard = 0;
    while !(v.raster() == line && v.cycle() == cycle) {
        v.tick(m);
        guard += 1;
        assert!(guard < 63 * 312 * 2, "run_to did not terminate");
    }
}

fn run_frame(v: &mut Vic, m: &mut Mem) {
    v.take_frame();
    let mut guard = 0;
    while !v.take_frame() {
        v.tick(m);
        guard += 1;
        assert!(guard <= 63 * 312 + 1);
    }
}

fn px(v: &Vic, row: usize, col: usize) -> u8 {
    v.framebuffer()[row * FB_W + col]
}

#[test]
fn frame_and_cycle_counts() {
    let (mut v, mut m) = text_setup();
    let mut frames = 0;
    let mut n = 0u32;
    v.tick(&mut m);
    assert_eq!((v.raster(), v.cycle()), (0, 1));
    n += 1;
    let mut last = (0u16, 1u8);
    while frames < 3 {
        v.tick(&mut m);
        n += 1;
        let now = (v.raster(), v.cycle());
        if last.1 == 63 {
            assert_eq!(now.1, 1);
            assert_eq!(now.0, (last.0 + 1) % 312);
        } else {
            assert_eq!(now, (last.0, last.1 + 1));
        }
        last = now;
        if v.take_frame() {
            frames += 1;
            assert_eq!(now, (0, 1)); // group 63 of line 311 is output in tick 1
            assert_eq!(n, frames * 63 * 312 + 1);
        }
    }
}

#[test]
fn bad_line_ba_pattern() {
    let (mut v, mut m) = text_setup();
    run_frame(&mut v, &mut m);
    run_to(&mut v, &mut m, 0x32, 63);
    let c0 = m.creads;
    let mut low = vec![];
    for _ in 0..63 {
        v.tick(&mut m);
        if !v.ba() {
            low.push(v.cycle());
        }
    }
    assert_eq!(v.raster(), 0x33);
    assert_eq!(low, (12..=54).collect::<Vec<u8>>());
    assert_eq!(m.creads - c0, 40);
    // a CPU executing only reads loses 43 cycles, one doing 3 writes first loses 40
    assert_eq!(low.len(), 43);
    // non bad line: BA stays high
    for _ in 0..63 {
        v.tick(&mut m);
        assert!(v.ba());
    }
}

#[test]
fn bad_lines_only_in_window() {
    let (mut v, mut m) = text_setup();
    run_frame(&mut v, &mut m);
    let mut bad_lines = vec![];
    for _ in 0..63 * 312 {
        v.tick(&mut m);
        if v.cycle() == 30 && !v.ba() {
            bad_lines.push(v.raster());
        }
    }
    assert_eq!(bad_lines.len(), 25);
    assert_eq!(bad_lines[0], 0x33);
    assert_eq!(*bad_lines.last().unwrap(), 0x33 + 24 * 8);
}

fn ba_cycles_over(v: &mut Vic, m: &mut Mem, lines: u16) -> Vec<(u16, u8)> {
    let mut out = vec![];
    for _ in 0..(63 * lines as u32) {
        v.tick(m);
        if !v.ba() {
            out.push((v.raster(), v.cycle()));
        }
    }
    out
}

#[test]
fn sprite_ba_pattern() {
    for n in 0..8u8 {
        let (mut v, mut m) = text_setup();
        v.write(0x11, 0x0b); // display off: no bad lines
        v.write(0x15, 1 << n);
        v.write(1 + 2 * n, 100);
        run_to(&mut v, &mut m, 99, 63);
        let got = ba_cycles_over(&mut v, &mut m, 3);
        let p: i32 = if n < 3 { 58 + 2 * n as i32 } else { 1 + 2 * (n as i32 - 3) };
        let mut want = vec![];
        for l in 100..104u16 {
            for k in -3..=1 {
                let mut c = p + k;
                let mut ln = l;
                if c < 1 {
                    c += 63;
                    ln -= 1;
                }
                if ln == 100 && c < 55 {
                    continue; // DMA starts in cycle 55 of line 100
                }
                if ln >= 100 && ln < 103 {
                    want.push((ln, c as u8));
                }
            }
        }
        want.sort();
        assert_eq!(got, want, "sprite {n}");
    }
    // all sprites: one continuous block 55..63, 1..10
    let (mut v, mut m) = text_setup();
    v.write(0x11, 0x0b);
    v.write(0x15, 0xff);
    for n in 0..8 {
        v.write(1 + 2 * n, 100);
    }
    run_to(&mut v, &mut m, 100, 63);
    let got = ba_cycles_over(&mut v, &mut m, 1);
    let want: Vec<(u16, u8)> = (1..=10).map(|c| (101, c)).chain((55..=63).map(|c| (101, c))).collect();
    assert_eq!(got, want);
    // sprite DMA lasts 21 lines
    let (mut v, mut m) = text_setup();
    v.write(0x11, 0x0b);
    v.write(0x15, 1);
    v.write(1, 100);
    run_to(&mut v, &mut m, 99, 63);
    let got = ba_cycles_over(&mut v, &mut m, 30);
    let lines: Vec<u16> = got.iter().filter(|x| x.1 == 58).map(|x| x.0).collect();
    assert_eq!(lines, (100..=120).collect::<Vec<u16>>());
}

#[test]
fn raster_irq_timing() {
    let (mut v, mut m) = text_setup();
    v.write(0x1a, 1);
    v.write(0x12, 100);
    run_to(&mut v, &mut m, 99, 63);
    assert!(!v.irq());
    v.tick(&mut m);
    assert_eq!((v.raster(), v.cycle()), (100, 1));
    assert!(v.irq());
    assert_eq!(v.read(0x19) & 0x81, 0x81);
    v.write(0x19, 0x01);
    assert!(!v.irq());
    run_to(&mut v, &mut m, 101, 63);
    assert!(!v.irq(), "edge triggered: no second IRQ in the same line");
    // line 0: in cycle 2
    v.write(0x12, 0);
    run_to(&mut v, &mut m, 0, 1);
    assert!(!v.irq());
    v.tick(&mut m);
    assert!(v.irq());
    v.write(0x19, 0xff);
    // write creating a match fires immediately
    run_to(&mut v, &mut m, 50, 20);
    assert!(!v.irq());
    v.write(0x12, 50);
    assert!(v.irq());
    v.write(0x19, 1);
    // line > 255 via $D011 bit 7
    v.write(0x12, (300u16 & 0xff) as u8);
    v.write(0x11, 0x9b);
    run_to(&mut v, &mut m, 299, 63);
    assert!(!v.irq());
    v.tick(&mut m);
    assert!(v.irq());
    assert_eq!(v.read(0x11) & 0x80, 0x80);
    assert_eq!(v.read(0x12), 300u16 as u8);
}

#[test]
fn text_and_bitmap_pixel_position() {
    let (mut v, mut m) = text_setup();
    run_frame(&mut v, &mut m);
    run_frame(&mut v, &mut m);
    assert_eq!(px(&v, 51, 123), BORDER);
    assert_eq!(px(&v, 51, 124), 1);
    assert_eq!(px(&v, 51, 125), BG);
    assert_eq!(px(&v, 51, 131), 1);
    assert_eq!(px(&v, 51, 132), 1);
    assert_eq!(px(&v, 250, 443), 1);
    assert_eq!(px(&v, 250, 442), BG);
    assert_eq!(px(&v, 250, 444), BORDER);
    assert_eq!(px(&v, 50, 124), BORDER);
    assert_eq!(px(&v, 251, 124), BORDER);
    // display window bounds
    for row in [51usize, 150, 250] {
        assert_ne!(px(&v, row, 124), BORDER);
        assert_ne!(px(&v, row, 443), BORDER);
        assert_eq!(px(&v, row, 123), BORDER);
        assert_eq!(px(&v, row, 444), BORDER);
    }
    // xscroll 1 shifts by one pixel
    v.write(0x16, 0x09);
    run_frame(&mut v, &mut m);
    assert_eq!(px(&v, 51, 124), BG);
    assert_eq!(px(&v, 51, 125), 1);
    // 38 columns / 24 rows
    v.write(0x16, 0x00);
    v.write(0x11, 0x13);
    run_frame(&mut v, &mut m);
    assert_eq!(px(&v, 100, 130), BORDER);
    assert_ne!(px(&v, 100, 131), BORDER);
    assert_ne!(px(&v, 100, 434), BORDER);
    assert_eq!(px(&v, 100, 435), BORDER);
    assert_eq!(px(&v, 54, 200), BORDER);
    assert_ne!(px(&v, 55, 200), BORDER);
    assert_ne!(px(&v, 246, 200), BORDER);
    assert_eq!(px(&v, 247, 200), BORDER);

    // bitmap mode
    let mut v = Vic::new();
    let mut m = Mem::new();
    m.ram[0x2000] = 0x80;
    m.ram[0x2000 + 7] = 0x01;
    m.ram[0x400] = 0x12;
    v.write(0x11, 0x3b);
    v.write(0x16, 0x08);
    v.write(0x18, 0x18);
    v.write(0x20, BORDER);
    run_frame(&mut v, &mut m);
    run_frame(&mut v, &mut m);
    assert_eq!(px(&v, 51, 123), BORDER);
    assert_eq!(px(&v, 51, 124), 1);
    assert_eq!(px(&v, 51, 125), 2);
    assert_eq!(px(&v, 58, 131), 1);
    assert_eq!(px(&v, 58, 130), 2);
    assert_eq!(px(&v, 52, 124), 2);
}

#[test]
fn invalid_mode_is_black_but_collides() {
    let (mut v, mut m) = text_setup();
    v.write(0x11, 0x5b | 0x20); // ECM+BMM
    v.write(0x21, 5);
    v.write(0x15, 1);
    v.write(0x00, 24);
    v.write(0x01, 50);
    v.write(0x27, 7);
    m.ram[0x7f8] = 0x80;
    for i in 0..63 {
        m.ram[0x2000 + i] = 0xff;
    }
    // bitmap data (ECM masks address with $39FF -> $0000..) : put pattern there
    for i in 0..0x200 {
        m.ram[i] = 0xff;
    }
    v.write(0x1b, 1); // sprite behind foreground
    run_frame(&mut v, &mut m);
    run_frame(&mut v, &mut m);
    assert_eq!(px(&v, 60, 200), 0);
    assert_eq!(px(&v, 51, 124), 0); // foreground in front of sprite: black
    assert_eq!(v.read(0x1f), 1);
}

#[test]
fn sprite_position_matches_display_corner() {
    let mut v = Vic::new();
    let mut m = Mem::new();
    v.write(0x11, 0x1b);
    v.write(0x16, 0x08);
    v.write(0x18, 0x14);
    v.write(0x20, BORDER);
    v.write(0x21, BG);
    v.write(0x15, 1);
    v.write(0x00, 24);
    v.write(0x01, 50);
    v.write(0x27, 7);
    m.ram[0x7f8] = 0x80;
    for i in 0..63 {
        m.ram[0x2000 + i] = 0xff;
    }
    run_frame(&mut v, &mut m);
    run_frame(&mut v, &mut m);
    assert_eq!(px(&v, 51, 124), 7);
    assert_eq!(px(&v, 51, 147), 7);
    assert_eq!(px(&v, 51, 148), BG);
    assert_eq!(px(&v, 50, 124), BORDER);
    assert_eq!(px(&v, 71, 124), 7);
    assert_eq!(px(&v, 72, 124), BG);
    // x expansion doubles width, y expansion doubles height
    v.write(0x1d, 1);
    v.write(0x17, 1);
    run_frame(&mut v, &mut m);
    run_frame(&mut v, &mut m);
    assert_eq!(px(&v, 51, 171), 7);
    assert_eq!(px(&v, 51, 172), BG);
    assert_eq!(px(&v, 92, 124), 7);
    assert_eq!(px(&v, 93, 124), BG);
}

/// X coordinates wrap: $1F0..$1F7 is followed by 0. X >= $1F8 is never shown.
/// Checked via sprite-sprite collisions, which also happen under the border.
#[test]
fn sprite_x_wrap() {
    let run = |x0: u16, x1: u16| -> u8 {
        let mut v = Vic::new();
        let mut m = Mem::new();
        v.write(0x11, 0x0b);
        v.write(0x18, 0x14);
        v.write(0x15, 3);
        v.write(0x10, ((x0 >> 8) | ((x1 >> 8) << 1)) as u8);
        v.write(0x00, x0 as u8);
        v.write(0x02, x1 as u8);
        v.write(0x01, 100);
        v.write(0x03, 100);
        m.ram[0x7f8] = 0x80;
        m.ram[0x7f9] = 0x81;
        for i in 0..63 {
            m.ram[0x2000 + i] = 0xff;
            m.ram[0x2040 + i] = if i % 3 == 0 { 0x80 } else { 0 };
        }
        run_frame(&mut v, &mut m);
        v.read(0x1e)
    };
    // sprite 1 has a single pixel at its X; sprite 0 is 24 pixels wide
    assert_eq!(run(0x1f0, 15), 3); // last pixel of sprite 0 after wrap is X=15
    assert_eq!(run(0x1f0, 16), 0);
    assert_eq!(run(0x1f8, 0x1f8), 0); // never displayed
    assert_eq!(run(0x1f7, 0x1f7), 3);
    assert_eq!(run(0x190, 0x1a7), 3);
    assert_eq!(run(0x190, 0x1a8), 0);
}

/// Bad line condition created in cycle 14: c-accesses 15..17 happen while
/// AEC is still high and read $FF (FLI bug), BA low 15..54.
#[test]
fn fli_bug_mid_line_bad_line() {
    let (mut v, mut m) = text_setup();
    for r in 0..8 {
        m.ram[0x1000 + 0xff * 8 + r] = 0xff;
    }
    run_frame(&mut v, &mut m);
    let mut low = vec![];
    loop {
        v.tick(&mut m);
        let (l, c) = (v.raster(), v.cycle());
        if l == 100 && !v.ba() {
            low.push(c);
        }
        if l == 100 && c == 14 {
            v.write(0x11, 0x1c); // 100 & 7 == 4
        }
        if l == 101 && c == 1 {
            v.write(0x11, 0x1b);
        }
        if v.take_frame() {
            break;
        }
    }
    assert_eq!(low, (15..=54).collect::<Vec<u8>>());
    for col in 124..148 {
        assert_eq!(px(&v, 100, col), 15, "col {col}");
    }
    assert_eq!(px(&v, 100, 148), 1);
    assert_eq!(px(&v, 100, 149), BG);
}

#[test]
fn multicolour_sprite() {
    let mut v = Vic::new();
    let mut m = Mem::new();
    v.write(0x11, 0x1b);
    v.write(0x16, 0x08);
    v.write(0x18, 0x14);
    v.write(0x21, BG);
    v.write(0x15, 1);
    v.write(0x1c, 1);
    v.write(0x00, 24);
    v.write(0x01, 50);
    v.write(0x25, 2);
    v.write(0x26, 3);
    v.write(0x27, 4);
    m.ram[0x7f8] = 0x80;
    m.ram[0x2000] = 0b01_10_11_00;
    run_frame(&mut v, &mut m);
    run_frame(&mut v, &mut m);
    let row: Vec<u8> = (124..132).map(|c| px(&v, 51, c)).collect();
    assert_eq!(row, vec![2, 2, 4, 4, 3, 3, BG, BG]);
}

#[test]
fn collisions() {
    let mut v = Vic::new();
    let mut m = Mem::new();
    v.write(0x11, 0x1b);
    v.write(0x18, 0x14);
    v.write(0x1a, 0x06);
    v.write(0x15, 3);
    v.write(0x00, 100);
    v.write(0x01, 100);
    v.write(0x02, 110);
    v.write(0x03, 105);
    m.ram[0x7f8] = 0x80;
    m.ram[0x7f9] = 0x80;
    for i in 0..63 {
        m.ram[0x2000 + i] = 0xff;
    }
    run_frame(&mut v, &mut m);
    assert!(v.irq());
    assert_eq!(v.read(0x19) & 0x84, 0x84);
    assert_eq!(v.read(0x1e), 3);
    assert_eq!(v.read(0x1e), 0);
    assert_eq!(v.read(0x1f), 0);
    v.write(0x19, 0xff);
    assert!(!v.irq());
    // sprite-background
    v.write(0x15, 1);
    for i in 0..1000 {
        m.ram[0x400 + i] = 1;
    }
    m.ram[0x1008 + 2] = 0x10;
    run_frame(&mut v, &mut m);
    assert_eq!(v.read(0x1f), 1);
    assert_eq!(v.read(0x1e), 0);
    assert!(v.irq());
    assert_eq!(v.read(0x19) & 2, 2);
}

#[test]
fn fld_moves_display() {
    let (mut v, mut m) = text_setup();
    run_frame(&mut v, &mut m);
    // frame with FLD from line $2F to $4F
    let mut ba_low_lines = 0;
    loop {
        v.tick(&mut m);
        let (l, c) = (v.raster(), v.cycle());
        if (0x30..=0x50).contains(&l) && !v.ba() {
            ba_low_lines += 1;
        }
        if c == 62 && (0x2f..=0x4f).contains(&l) {
            v.write(0x11, 0x18 | ((l + 2) & 7) as u8);
        }
        if v.take_frame() {
            break;
        }
    }
    assert_eq!(ba_low_lines, 0);
    for row in 51..81 {
        assert_eq!(px(&v, row, 124), BG, "row {row}");
    }
    assert_eq!(px(&v, 81, 124), 1);
    assert_eq!(px(&v, 81, 125), BG);
}

#[test]
fn open_top_bottom_border() {
    let (mut v, mut m) = text_setup();
    run_frame(&mut v, &mut m);
    for _ in 0..2 {
        loop {
            v.tick(&mut m);
            let (l, c) = (v.raster(), v.cycle());
            if l == 0xf9 && c == 10 {
                v.write(0x11, 0x13);
            }
            if l == 300 && c == 10 {
                v.write(0x11, 0x1b);
            }
            if v.take_frame() {
                break;
            }
        }
    }
    assert_eq!(px(&v, 260, 200), BG);
    assert_eq!(px(&v, 10, 200), BG);
    assert_eq!(px(&v, 260, 100), BORDER); // side borders stay
    // without the trick the border is closed
    run_frame(&mut v, &mut m);
    assert_eq!(px(&v, 260, 200), BORDER);
}

#[test]
fn open_side_border() {
    for (wc, open) in [(55u8, false), (56, true), (57, false)] {
        let (mut v, mut m) = text_setup();
        run_frame(&mut v, &mut m);
        loop {
            v.tick(&mut m);
            let (l, c) = (v.raster(), v.cycle());
            if l == 100 && c == wc {
                v.write(0x16, 0x00);
            }
            if l == 100 && c == 58 {
                v.write(0x16, 0x08);
            }
            if v.take_frame() {
                break;
            }
        }
        assert_eq!(px(&v, 99, 450), BORDER);
        assert_eq!(px(&v, 100, 450) != BORDER, open, "write in cycle {wc}");
        assert_eq!(px(&v, 100, 500) != BORDER, open);
        assert_eq!(px(&v, 101, 450), BORDER);
        // stays open across the line end until the left compare of row 101
        assert_eq!(px(&v, 101, 50) != BORDER, open);
        assert_eq!(px(&v, 101, 123) != BORDER, open);
    }
}

#[test]
fn sprite_in_open_side_border() {
    let (mut v, mut m) = text_setup();
    v.write(0x15, 1);
    v.write(0x10, 1);
    v.write(0x00, 0x60); // X = $160 -> column 452
    v.write(0x01, 100);
    v.write(0x27, 7);
    m.ram[0x7f8] = 0x80;
    for i in 0..63 {
        m.ram[0x2000 + i] = 0xff;
    }
    run_frame(&mut v, &mut m);
    loop {
        v.tick(&mut m);
        let (l, c) = (v.raster(), v.cycle());
        if c == 56 && (100..=125).contains(&l) {
            v.write(0x16, 0x00);
        }
        if c == 58 {
            v.write(0x16, 0x08);
        }
        if v.take_frame() {
            break;
        }
    }
    assert_eq!(px(&v, 105, 452), 7);
    assert_eq!(px(&v, 105, 451), BG);
}

#[test]
fn y_expansion_crunch_changes_mcbase() {
    // clearing YE in cycle 15 while the flip-flop is reset must crunch MC
    let (mut v, mut m) = text_setup();
    v.write(0x11, 0x0b);
    v.write(0x15, 1);
    v.write(0x17, 1);
    v.write(0x01, 100);
    run_to(&mut v, &mut m, 102, 15);
    // flip-flop state on line 102: reset on odd lines after DMA start
    let ff = v.sp_yff & 1;
    let (b, mc) = (v.sp_mcbase[0], v.sp_mc[0]);
    v.write(0x17, 0);
    v.tick(&mut m);
    if ff == 0 {
        assert_eq!(v.sp_mcbase[0], (0x2a & (b & mc)) | (0x15 & (b | mc)));
    } else {
        assert_eq!(v.sp_mcbase[0], mc);
    }
}

#[test]
fn register_reads() {
    let mut v = Vic::new();
    for r in 0x2f..=0x3f {
        assert_eq!(v.read(r), 0xff);
    }
    assert_eq!(v.read(0x16) & 0xc0, 0xc0);
    assert_eq!(v.read(0x18) & 1, 1);
    assert_eq!(v.read(0x19) & 0x70, 0x70);
    assert_eq!(v.read(0x1a) & 0xf0, 0xf0);
    for r in 0x20..=0x2e {
        v.write(r, 0);
        assert_eq!(v.read(r), 0xf0);
    }
    v.write(0x00, 0x5a);
    assert_eq!(v.peek(0x40), 0x5a);
}

#[test]
fn lightpen_once_per_frame() {
    let (mut v, mut m) = text_setup();
    v.write(0x1a, 8);
    run_to(&mut v, &mut m, 120, 30);
    v.set_lightpen(true);
    assert!(v.irq());
    assert_eq!(v.read(0x14), 120);
    // 6569: a trigger in cycle N latches the X of cycle N+1 (lp-trigger test2)
    assert_eq!(v.read(0x13), (X0[31] >> 1) as u8);
    v.write(0x19, 8);
    v.set_lightpen(false);
    v.set_lightpen(true);
    assert!(!v.irq());
}

#[test]
fn snapshot_determinism() {
    let (mut v, mut m) = text_setup();
    v.write(0x15, 0x0f);
    for n in 0..4u8 {
        v.write(2 * n, 40 + 30 * n);
        v.write(2 * n + 1, 60 + 20 * n);
        m.ram[0x7f8 + n as usize] = 0x80;
    }
    v.write(0x17, 0x05);
    v.write(0x1d, 0x0a);
    v.write(0x1c, 0x03);
    for i in 0..63 {
        m.ram[0x2000 + i] = (i * 37) as u8;
    }
    run_to(&mut v, &mut m, 70, 22); // mid-line, sprites shifting, bad line nearby
    let mut buf = vec![];
    v.snap(&mut Snapper::save(&mut buf));
    let mut w = Vic::new();
    let mut s = Snapper::load(&buf);
    w.snap(&mut s);
    assert_eq!(s.finish(), Ok(()));
    let mut m2 = m.clone();
    for i in 0..(63 * 312 * 2 + 1234) {
        v.tick(&mut m);
        w.tick(&mut m2);
        assert_eq!(v.ba(), w.ba(), "tick {i}");
        assert_eq!(v.irq(), w.irq());
        assert_eq!(v.last_phi1(), w.last_phi1());
        if i == 5000 {
            v.write(0x11, 0x1c);
            w.write(0x11, 0x1c);
        }
    }
    assert_eq!(v.framebuffer(), w.framebuffer());
    let (mut a, mut b) = (vec![], vec![]);
    v.snap(&mut Snapper::save(&mut a));
    w.snap(&mut Snapper::save(&mut b));
    assert_eq!(a, b);
    // truncated snapshot fails
    let mut s = Snapper::load(&buf[..buf.len() / 2]);
    Vic::new().snap(&mut s);
    assert!(s.finish().is_err());
}

#[test]
#[ignore]
fn bench_ns_per_tick() {
    let (mut v, mut m) = text_setup();
    v.write(0x15, 0xff);
    for n in 0..8u8 {
        v.write(2 * n, 30 + 35 * n);
        v.write(2 * n + 1, 60 + 22 * n);
        m.ram[0x7f8 + n as usize] = 0x80;
    }
    for i in 0..63 {
        m.ram[0x2000 + i] = 0xaa;
    }
    let run = |v: &mut Vic, m: &mut Mem, frames: u32| {
        let t = std::time::Instant::now();
        for _ in 0..frames * 63 * 312 {
            v.tick(m);
        }
        t.elapsed().as_nanos() as f64 / (frames * 63 * 312) as f64
    };
    run(&mut v, &mut m, 20);
    let with_sprites = run(&mut v, &mut m, 200);
    v.write(0x15, 0);
    let text = run(&mut v, &mut m, 200);
    v.write(0x11, 0x0b);
    let blank = run(&mut v, &mut m, 200);
    println!("ns/tick: text+8 sprites {with_sprites:.1}, text {text:.1}, blank {blank:.1}");
}

/// A colour register write in cycle N is visible from framebuffer column
/// (N-1)*8-3 on, i.e. from pixel 5 of the previous group (VICE tests
/// colorsplit, greydot, spritesplit: the old rule "(N-1)*8" was 3 pixels late).
#[test]
fn colour_write_position() {
    let (mut v, mut m) = text_setup();
    run_frame(&mut v, &mut m);
    loop {
        v.tick(&mut m);
        let (l, c) = (v.raster(), v.cycle());
        if l == 30 && c == 20 {
            v.write(0x20, 2);
        }
        if l == 30 && c == 40 {
            v.write(0x20, BORDER);
        }
        if l == 100 && c == 30 {
            v.write(0x21, 5);
        }
        if l == 100 && c == 31 {
            v.write(0x21, BG);
        }
        if v.take_frame() {
            break;
        }
    }
    assert_eq!(px(&v, 30, 148), BORDER);
    assert_eq!(px(&v, 30, 149), 2);
    assert_eq!(px(&v, 30, 308), 2);
    assert_eq!(px(&v, 30, 309), BORDER);
    // char pixels of '1' ($81) at 228/235; background at 229..234
    assert_eq!(px(&v, 100, 228), 1);
    assert_eq!(px(&v, 100, 229), 5);
    assert_eq!(px(&v, 100, 234), 5);
    assert_eq!(px(&v, 100, 235), 1);
    assert_eq!(px(&v, 100, 237), BG);
}

/// Sprite crossing the line end inside an opened side border.
#[test]
fn sprite_across_line_end_in_open_border() {
    let (mut v, mut m) = text_setup();
    v.write(0x15, 2);
    v.write(0x10, 2);
    v.write(0x02, 0x80); // X = $180 -> column 484..503, then 0..3 of next row
    v.write(0x03, 100);
    v.write(0x28, 8);
    m.ram[0x7f9] = 0x80;
    for i in 0..63 {
        m.ram[0x2000 + i] = 0xff;
    }
    run_frame(&mut v, &mut m);
    loop {
        v.tick(&mut m);
        let (l, c) = (v.raster(), v.cycle());
        if c == 56 && (100..=125).contains(&l) {
            v.write(0x16, 0x00);
        }
        if c == 58 {
            v.write(0x16, 0x08);
        }
        if v.take_frame() {
            break;
        }
    }
    assert_eq!(px(&v, 105, 483), BG);
    assert_eq!(px(&v, 105, 484), 8);
    assert_eq!(px(&v, 105, 503), 8);
    assert_eq!(px(&v, 106, 3), 8);
    assert_eq!(px(&v, 106, 4), BG);
}
