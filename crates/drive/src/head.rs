//! Disk rotation, read/write head and the 1541 read/write electronics (clock recovery,
//! shift registers, SYNC and BYTE READY).
//!
//! Time base: 16 MHz ticks, 16 per 1 MHz CPU cycle. One revolution (300 rpm) = 200000 cycles =
//! `REV` ticks. The rotation angle is kept in ticks, so the head position on any half track is
//! `angle * bits / REV` and stays proportional when changing tracks. A track's bits are spread
//! evenly over one revolution; a 1 bit is a flux transition at the start of its cell.
//!
//! Decoder (as on the 1541 board): a 4 bit counter (UE7) runs at 16 MHz, is preset to the zone
//! value (PB5/PB6) on overflow and on every flux transition, so its carry comes every 16-zone ticks.
//! A second counter (UF4) counts these carries and is cleared on flux transitions. Each time its
//! low two bits become %10 a bit cell ends: the bit is 1 if UF4 bits 2-3 are zero (a flux arrived
//! within this cell), else 0. Bit cell = 4*(16-zone)/16 us, i.e. 26..32 cycles per byte.

use crate::disk::{Disk, Track, ZONE_BYTES};
use c64_common::{Snap, Snapper};

pub const REV: u32 = 3_200_000;
/// Nominal length of an unformatted (empty) track, used only for timing.
const EMPTY_BITS: u32 = 6250 * 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    pub disk: Option<Disk>,
    /// Half track in the 2..=85 convention (track 1 = 2, track 18 = 36).
    pub half_track: u8,
    pub angle: u32,
    // Derived from angle and track (not snapshotted).
    idx: u32,
    next_boundary: u32,
    len: u32,

    pub ue7: u8,
    pub uf4: u8,
    pub rsr: u16,
    pub bit_count: u8,
    pub byte_ready: bool,
    pub wsr: u8,
    pub write_ptr: u32,
    pub write_mode: bool,
    zero_run: u8,
    rnd_ones: u8,
    lfsr: u32,
    pub dirty: bool,
}

impl Default for Head { fn default() -> Self { Self::new() } }

impl Snap for Head {
    fn snap(&mut self, s: &mut Snapper) {
        self.disk.snap(s);
        self.half_track.snap(s);
        self.angle.snap(s);
        self.ue7.snap(s);
        self.uf4.snap(s);
        self.rsr.snap(s);
        self.bit_count.snap(s);
        self.byte_ready.snap(s);
        self.wsr.snap(s);
        self.write_ptr.snap(s);
        self.write_mode.snap(s);
        self.zero_run.snap(s);
        self.rnd_ones.snap(s);
        self.lfsr.snap(s);
        self.dirty.snap(s);
        if s.is_loading() {
            self.half_track = self.half_track.clamp(2, 85);
            self.angle %= REV;
            self.ue7 = self.ue7.min(15);
            self.uf4 &= 15;
            self.rsr &= 0x3FF;
            self.bit_count &= 7;
            if self.lfsr == 0 { self.lfsr = 1; }
            self.resync();
            if self.write_ptr >= self.len { self.write_ptr = 0; }
        }
    }
}

impl Head {
    pub fn new() -> Self {
        let mut h = Head {
            disk: None, half_track: 36, angle: 0, idx: 0, next_boundary: 0, len: EMPTY_BITS,
            ue7: 0, uf4: 0, rsr: 0, bit_count: 0, byte_ready: false, wsr: 0, write_ptr: 0,
            write_mode: false, zero_run: 0, rnd_ones: 0, lfsr: 0x1234_5678, dirty: false,
        };
        h.resync();
        h
    }

    fn track(&self) -> Option<&Track> {
        let d = self.disk.as_ref()?;
        let t = d.tracks.get(self.half_track as usize - 2)?;
        if t.is_empty() { None } else { Some(t) }
    }

    /// Bits on the current track (nominal length if unformatted).
    pub fn track_bits(&self) -> u32 { self.len }
    /// Bit index currently under the head.
    pub fn bit_index(&self) -> u32 { self.idx }

    fn boundary(&self, i: u32) -> u32 {
        if i >= self.len { REV } else { ((i as u64 * REV as u64 + self.len as u64 - 1) / self.len as u64) as u32 }
    }

    /// Recomputes the bit position from the angle (after track change or media change).
    pub fn resync(&mut self) {
        self.len = self.track().map(|t| t.len_bits()).unwrap_or(EMPTY_BITS).max(8);
        self.angle %= REV;
        self.idx = ((self.angle as u64 * self.len as u64) / REV as u64) as u32;
        self.next_boundary = self.boundary(self.idx + 1);
        if self.write_mode { self.write_ptr = self.idx; }
    }

    pub fn set_disk(&mut self, d: Option<Disk>) {
        self.disk = d;
        self.dirty = false;
        self.resync();
    }

    /// Moves the head by one half track (clamped to the mechanical range).
    pub fn step(&mut self, up: bool) {
        let h = if up { self.half_track.saturating_add(1) } else { self.half_track.saturating_sub(1) };
        let h = h.clamp(2, 85);
        if h != self.half_track { self.half_track = h; self.resync(); }
    }

    pub fn sync(&self) -> bool { !self.write_mode && self.rsr == 0x3FF }

    fn random(&mut self) -> bool {
        let mut x = self.lfsr;
        x ^= x << 13; x ^= x >> 17; x ^= x << 5;
        self.lfsr = x;
        x & 0x100 != 0
    }

    /// Switches between read (false) and write (true) mode.
    pub fn set_write_mode(&mut self, w: bool) {
        if w != self.write_mode {
            self.write_mode = w;
            if w { self.write_ptr = self.idx; }
        }
    }

    /// Advances one 1 MHz cycle with the motor running.
    /// `zone`: PB5/PB6 density value; `pa_out`: VIA2 port A output (byte to write); `protect`: WPS.
    pub fn cycle(&mut self, zone: u8, pa_out: u8, protect: bool) {
        let mut rem = 16u32;
        while rem > 0 {
            let to_b = self.next_boundary - self.angle;
            let to_c = 16 - self.ue7 as u32;
            let st = rem.min(to_b).min(to_c);
            self.angle += st;
            self.ue7 += st as u8;
            rem -= st;
            if self.angle == self.next_boundary { self.boundary_reached(zone); }
            if self.ue7 >= 16 {
                self.ue7 = zone & 3;
                self.carry(pa_out, zone, protect);
            }
        }
    }

    fn boundary_reached(&mut self, zone: u8) {
        if self.angle >= REV { self.angle = 0; self.idx = 0; } else { self.idx += 1; }
        self.next_boundary = self.boundary(self.idx + 1);
        if self.write_mode { return; }
        let bit = match self.track() { Some(t) => t.bit(self.idx), None => 0 };
        let flux = if bit != 0 {
            self.zero_run = 0;
            self.rnd_ones = 0;
            true
        } else {
            self.zero_run = self.zero_run.saturating_add(1);
            if self.zero_run > 3 {
                // No flux for a while: the amplifier picks up noise.
                let r = self.random() && self.rnd_ones < 7;
                if r { self.rnd_ones += 1 } else { self.rnd_ones = 0 }
                r
            } else { false }
        };
        if flux {
            self.ue7 = zone & 3;
            self.uf4 = 0;
            self.byte_ready = false;
        }
    }

    fn carry(&mut self, pa_out: u8, zone: u8, protect: bool) {
        self.uf4 = (self.uf4 + 1) & 15;
        match self.uf4 & 3 {
            0 => self.byte_ready = false,
            2 => {
                let bit = (self.uf4 & 0x0C == 0) as u16;
                self.rsr = ((self.rsr << 1) | bit) & 0x3FF;
                if self.write_mode {
                    let out = self.wsr >> 7;
                    self.wsr <<= 1;
                    self.write_bit(out, zone, protect);
                    self.count_bit(pa_out);
                } else if self.rsr == 0x3FF {
                    self.bit_count = 0;
                } else {
                    self.count_bit(pa_out);
                }
            }
            _ => {}
        }
    }

    fn count_bit(&mut self, pa_out: u8) {
        self.bit_count += 1;
        if self.bit_count == 8 {
            self.bit_count = 0;
            self.byte_ready = true;
            self.wsr = pa_out; // UD3 is parallel loaded at every byte boundary
        }
    }

    fn write_bit(&mut self, bit: u8, zone: u8, protect: bool) {
        if protect { return; }
        let ht = self.half_track as usize - 2;
        let Some(d) = self.disk.as_mut() else { return };
        let Some(t) = d.tracks.get_mut(ht) else { return };
        if t.is_empty() {
            *t = Track { data: vec![0; ZONE_BYTES[(zone & 3) as usize]], speed: zone & 3 };
            self.dirty = true;
            self.resync();
            self.write_ptr = self.idx;
        }
        let Some(t) = self.disk.as_mut().and_then(|d| d.tracks.get_mut(ht)) else { return };
        let len = t.len_bits();
        if self.write_ptr >= len { self.write_ptr = 0; }
        if t.set_bit(self.write_ptr, bit) { self.dirty = true; }
        self.write_ptr += 1;
        if self.write_ptr >= len { self.write_ptr = 0; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::*;

    fn test_d64(tracks: u8) -> Vec<u8> {
        let secs: usize = (1..=tracks).map(|t| sectors_per_track(t) as usize).sum();
        let mut d = vec![0u8; secs * 256];
        for (i, b) in d.iter_mut().enumerate() { *b = (i * 7 + i / 256 * 13) as u8; }
        let bam = (1..18).map(|t| sectors_per_track(t) as usize).sum::<usize>() * 256;
        d[bam + 0xA2] = b'X';
        d[bam + 0xA3] = b'Y';
        d
    }

    /// Runs the head for `cycles` and records (cycle, byte) for every byte ready and sync starts.
    fn run(h: &mut Head, zone: u8, cycles: u32) -> (Vec<(u32, u8)>, Vec<u32>) {
        let mut bytes = vec![];
        let mut syncs = vec![];
        let (mut br, mut sy) = (h.byte_ready, h.sync());
        for c in 0..cycles {
            h.cycle(zone, 0, false);
            if h.byte_ready && !br { bytes.push((c, h.rsr as u8)); }
            if h.sync() && !sy { syncs.push(c); }
            br = h.byte_ready;
            sy = h.sync();
        }
        (bytes, syncs)
    }

    #[test]
    fn byte_timing_per_zone() {
        let disk = d64_to_disk(&test_d64(35)).unwrap();
        for (track, zone, cyc) in [(1u8, 3u8, 26u32), (20, 2, 28), (26, 1, 30), (32, 0, 32)] {
            let mut h = Head::new();
            h.half_track = track * 2;
            h.set_disk(Some(disk.clone()));
            let (bytes, syncs) = run(&mut h, zone, 200_000);
            assert_eq!(syncs.len(), 2 * sectors_per_track(track) as usize, "track {track}");
            // Intervals inside data blocks (consecutive byte readies without sync in between)
            let mut gaps = vec![];
            for w in bytes.windows(2) {
                let d = w[1].0 - w[0].0;
                if d < 40 { gaps.push(d); }
            }
            assert!(gaps.iter().all(|&d| d + 1 >= cyc && d <= cyc + 1), "track {track}: {:?}", &gaps[..20]);
            let n = gaps.len() as u32;
            let mean_x100 = gaps.iter().sum::<u32>() * 100 / n;
            assert!(mean_x100 >= cyc * 100 - 2 && mean_x100 <= cyc * 100 + 2, "mean {mean_x100}");
        }
    }

    #[test]
    fn reads_header_after_sync() {
        let disk = d64_to_disk(&test_d64(35)).unwrap();
        let mut h = Head::new();
        h.half_track = 36;
        h.set_disk(Some(disk));
        let (bytes, syncs) = run(&mut h, 2, 210_000);
        // The first byte after each sync: header $52 or data $55, alternating.
        let mut firsts = vec![];
        for &s in &syncs {
            if let Some(&(_, b)) = bytes.iter().find(|(c, _)| *c > s) { firsts.push(b); }
        }
        let n52 = firsts.iter().filter(|&&b| b == 0x52).count();
        let n55 = firsts.iter().filter(|&&b| b == 0x55).count();
        assert!(n52 >= 19 && n55 >= 19, "{firsts:x?}");
        // Decode one complete header from the byte stream
        let s = syncs[2];
        let hdr: Vec<u8> = bytes.iter().filter(|(c, _)| *c > s).take(10).map(|x| x.1).collect();
        let raw = gcr_decode(&hdr).unwrap();
        if raw[0] == 0x08 {
            assert_eq!(raw[3], 18);
            assert_eq!(raw[1], raw[2] ^ raw[3] ^ raw[4] ^ raw[5]);
            assert_eq!((raw[5], raw[4]), (b'X', b'Y'));
        } else {
            assert_eq!(raw[0], 0x07);
        }
    }

    #[test]
    fn sync_needs_ten_ones_and_resets_counter() {
        let mut t = Track { data: vec![0x55; 7692], speed: 3 };
        // 9 ones: not a sync
        t.data[99] = 0x54; t.data[100] = 0x7F; t.data[101] = 0xD5; // 7 + 2 = 9 ones
        t.data[199] = 0x54; t.data[200] = 0xFF; t.data[201] = 0xD5; // 8 + 2 = 10 ones
        let mut d = Disk::default();
        d.tracks[0] = t;
        let mut h = Head::new();
        h.half_track = 2;
        h.set_disk(Some(d));
        let (_, syncs) = run(&mut h, 3, 200_000);
        assert_eq!(syncs.len(), 1);
        let pos = syncs[0] as u64 * 7692 / 200_000; // byte index
        assert!((200..=202).contains(&pos), "{pos}");
    }

    #[test]
    fn unformatted_gives_noise_without_sync() {
        let mut h = Head::new();
        h.set_disk(Some(Disk::default()));
        let (bytes, syncs) = run(&mut h, 3, 400_000);
        assert!(syncs.is_empty());
        assert!(bytes.len() > 10000);
        let distinct: std::collections::BTreeSet<u8> = bytes.iter().map(|b| b.1).collect();
        assert!(distinct.len() > 50);
        // deterministic
        let mut h2 = Head::new();
        h2.set_disk(Some(Disk::default()));
        let (b2, _) = run(&mut h2, 3, 400_000);
        assert_eq!(bytes, b2);
    }

    #[test]
    fn proportional_track_change() {
        let disk = d64_to_disk(&test_d64(35)).unwrap();
        let mut h = Head::new();
        h.half_track = 2;
        h.set_disk(Some(disk));
        run(&mut h, 3, 100_000); // half a revolution
        let f1 = h.bit_index() as f64 / h.track_bits() as f64;
        for _ in 0..60 { h.step(true); }
        assert_eq!(h.half_track, 62);
        let f2 = h.bit_index() as f64 / h.track_bits() as f64;
        assert!((f1 - 0.5).abs() < 0.001 && (f1 - f2).abs() < 0.0001, "{f1} {f2}");
        for _ in 0..100 { h.step(false); }
        assert_eq!(h.half_track, 2);
        for _ in 0..100 { h.step(true); }
        assert_eq!(h.half_track, 85);
    }

    #[test]
    fn write_then_read_bytes() {
        let disk = d64_to_disk(&test_d64(35)).unwrap();
        let mut h = Head::new();
        h.half_track = 2;
        h.set_disk(Some(disk));
        run(&mut h, 3, 1000);
        // Write: 5 sync bytes then a pattern, feeding the next byte after each byte ready.
        let mut data = vec![0xFFu8; 6];
        let raw: Vec<u8> = (0..160).map(|i| (i * 37 + 5) as u8).collect();
        data.extend(gcr_encode(&raw)); // valid GCR: no long runs
        data.extend([0x55, 0x55]);
        h.set_write_mode(true);
        let mut k = 0;
        let mut br = false;
        let mut pa = data[0];
        while k < data.len() {
            h.cycle(3, pa, false);
            if h.byte_ready && !br { k += 1; pa = *data.get(k).unwrap_or(&0x55); }
            br = h.byte_ready;
        }
        h.set_write_mode(false);
        assert!(h.dirty);
        // Read back over one revolution; after a sync the pattern must appear.
        let (bytes, syncs) = run(&mut h, 3, 200_000);
        let want = &data[6..206];
        let mut found = false;
        for &s in &syncs {
            let got: Vec<u8> = bytes.iter().filter(|(c, _)| *c > s).take(200).map(|x| x.1).collect();
            if got == want { found = true; }
        }
        assert!(found);
    }

    #[test]
    fn write_protect_blocks_writes() {
        let disk = d64_to_disk(&test_d64(35)).unwrap();
        let mut h = Head::new();
        h.set_disk(Some(disk.clone()));
        h.set_write_mode(true);
        for _ in 0..10000 { h.cycle(2, 0x00, true); }
        assert!(!h.dirty);
        assert_eq!(h.disk.as_ref().unwrap(), &disk);
    }
}
