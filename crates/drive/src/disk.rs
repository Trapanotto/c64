//! Disk media: raw GCR bitstreams per half track, GCR coding, D64 and G64 conversion.

use c64_common::{Snap, Snapper};

/// Number of half tracks stored (track 1 .. track 42.5).
pub const HALF_TRACKS: usize = 84;
/// Standard track length in bytes per speed zone (0 = slowest, 3 = fastest).
pub const ZONE_BYTES: [usize; 4] = [6250, 6666, 7142, 7692];
/// Largest track size written into G64 files by default.
pub const G64_MAX_TRACK: usize = 7928;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum DiskError { UnknownFormat, BadSize, BadData }

/// Sectors on a (1-based) track.
pub fn sectors_per_track(track: u8) -> u8 {
    match track { 0..=17 => 21, 18..=24 => 19, 25..=30 => 18, _ => 17 }
}

/// Standard speed zone of a (1-based) track.
pub fn zone_for_track(track: u8) -> u8 {
    match track { 0..=17 => 3, 18..=24 => 2, 25..=30 => 1, _ => 0 }
}

// ---------------------------------------------------------------- GCR

const GCR_ENC: [u8; 16] = [
    0x0A, 0x0B, 0x12, 0x13, 0x0E, 0x0F, 0x16, 0x17,
    0x09, 0x19, 0x1A, 0x1B, 0x0D, 0x1D, 0x1E, 0x15,
];

const fn build_dec() -> [u8; 32] {
    let mut t = [0xFFu8; 32];
    let mut i = 0;
    while i < 16 { t[GCR_ENC[i] as usize] = i as u8; i += 1; }
    t
}
const GCR_DEC: [u8; 32] = build_dec();

/// Encodes a byte slice (length a multiple of 4) to GCR (5 bytes per 4 input bytes).
pub fn gcr_encode(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() / 4 * 5);
    for chunk in src.chunks(4) {
        let mut acc: u64 = 0;
        for i in 0..4 {
            let b = chunk.get(i).copied().unwrap_or(0);
            acc = (acc << 10) | ((GCR_ENC[(b >> 4) as usize] as u64) << 5) | GCR_ENC[(b & 15) as usize] as u64;
        }
        for i in (0..5).rev() { out.push((acc >> (i * 8)) as u8); }
    }
    out
}

/// Decodes GCR (length a multiple of 5). None if any 5-bit group is not a valid code.
pub fn gcr_decode(src: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(src.len() / 5 * 4);
    for chunk in src.chunks(5) {
        if chunk.len() < 5 { return None; }
        let mut acc: u64 = 0;
        for &b in chunk { acc = (acc << 8) | b as u64; }
        for i in (0..8).step_by(2) {
            let hi = GCR_DEC[((acc >> (35 - i * 5)) & 31) as usize];
            let lo = GCR_DEC[((acc >> (30 - i * 5)) & 31) as usize];
            if hi == 0xFF || lo == 0xFF { return None; }
            out.push((hi << 4) | lo);
        }
    }
    Some(out)
}

// ---------------------------------------------------------------- tracks

/// One half track: raw bytes, bits MSB first. Empty data = unformatted (no flux).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Track {
    pub data: Vec<u8>,
    /// Speed zone 0..3 the track was recorded with (G64 information).
    pub speed: u8,
}

impl Track {
    pub fn len_bits(&self) -> u32 { (self.data.len() * 8) as u32 }
    pub fn is_empty(&self) -> bool { self.data.is_empty() }
    #[inline]
    pub fn bit(&self, i: u32) -> u8 {
        match self.data.get((i >> 3) as usize) { Some(b) => (b >> (7 - (i & 7))) & 1, None => 0 }
    }
    #[inline]
    pub fn set_bit(&mut self, i: u32, v: u8) -> bool {
        if let Some(b) = self.data.get_mut((i >> 3) as usize) {
            let m = 0x80u8 >> (i & 7);
            let old = *b;
            if v != 0 { *b |= m } else { *b &= !m }
            return old != *b;
        }
        false
    }
    /// Reads `n` bytes starting at bit position `pos`, wrapping around.
    pub fn read_bytes(&self, pos: u32, n: usize) -> Vec<u8> {
        let len = self.len_bits();
        let mut out = Vec::with_capacity(n);
        if len == 0 { out.resize(n, 0); return out; }
        let mut p = pos % len;
        for _ in 0..n {
            let mut v = 0u8;
            for _ in 0..8 {
                v = (v << 1) | self.bit(p);
                p += 1;
                if p == len { p = 0; }
            }
            out.push(v);
        }
        out
    }
}

impl Snap for Track {
    fn snap(&mut self, s: &mut Snapper) {
        self.speed.snap(s);
        let mut n = self.data.len() as u32;
        n.snap(s);
        if s.is_loading() {
            if s.error().is_some() { return; }
            if n as usize > s.remaining() || n > 0x10000 { s.fail(c64_common::SnapError::BadData); return; }
            self.data = vec![0; n as usize];
        }
        s.bytes(&mut self.data);
        if self.speed > 3 { self.speed = 3; }
    }
}

/// A complete disk: always HALF_TRACKS entries; index i = half track i + 2 (track 1 = index 0).
#[derive(Clone, PartialEq, Debug)]
pub struct Disk { pub tracks: Vec<Track> }

impl Default for Disk {
    fn default() -> Self { Disk { tracks: vec![Track::default(); HALF_TRACKS] } }
}

impl Snap for Disk {
    fn snap(&mut self, s: &mut Snapper) {
        self.tracks.snap(s);
        if s.is_loading() { self.tracks.resize(HALF_TRACKS, Track::default()); }
    }
}

/// Builds track content byte by byte.
struct TrackBuilder { out: Vec<u8> }
impl TrackBuilder {
    fn fill(&mut self, v: u8, n: usize) { for _ in 0..n { self.out.push(v) } }
    fn put(&mut self, b: &[u8]) { self.out.extend_from_slice(b) }
}

/// D64 error codes (as stored in the error table).
pub mod err {
    pub const OK: u8 = 1;
    pub const HEADER_NOT_FOUND: u8 = 2; // 20
    pub const NO_SYNC: u8 = 3; // 21
    pub const DATA_NOT_FOUND: u8 = 4; // 22
    pub const DATA_CHECKSUM: u8 = 5; // 23
    pub const DECODE: u8 = 6; // 24
    pub const HEADER_CHECKSUM: u8 = 9; // 27
    pub const ID_MISMATCH: u8 = 0x0B; // 29
    pub const NOT_READY: u8 = 0x0F; // 74
}

/// Gap after each data block per speed zone (VICE disk_image_gap_size); the rest of the track is
/// filled with $55 at its end.
pub const ZONE_GAP: [usize; 4] = [9, 12, 17, 8];
/// Gap between header and data block.
pub const HEADER_GAP: usize = 9;

/// Encodes one standard track (1-based) from sector data; `errors` per sector (D64 codes).
/// Layout and error emulation as VICE (gcr_convert_sector_to_GCR): 20 header with ID $FF,
/// 21 no syncs, 22 data block ID $00 (data still readable), 23/27 inverted checksums, 29 ID1
/// inverted. All other codes (24, 25, 26, 28, 74, ...) leave the sector intact.
/// Sector 0 starts at the beginning of the data; see `d64_to_disk` for the track skew.
pub fn encode_track(track: u8, sectors: &[[u8; 256]], errors: &[u8], id: (u8, u8)) -> Track {
    let zone = zone_for_track(track);
    let total = ZONE_BYTES[zone as usize];
    let gap = ZONE_GAP[zone as usize];
    let mut b = TrackBuilder { out: Vec::with_capacity(total) };
    for (s, data) in sectors.iter().enumerate() {
        let e = errors.get(s).copied().unwrap_or(err::OK);
        let sync = if e == err::NO_SYNC { 0x55 } else { 0xFF };
        let (id1, id2) = id;
        let idm = if e == err::ID_MISMATCH { 0xFF } else { 0 };
        let mut chk = s as u8 ^ track ^ id2 ^ id1 ^ idm;
        if e == err::HEADER_CHECKSUM { chk ^= 0xFF; }
        let mark = if e == err::HEADER_NOT_FOUND { 0xFF } else { 0x08 };
        b.fill(sync, 5);
        b.put(&gcr_encode(&[mark, chk, s as u8, track, id2, id1 ^ idm, 0x0F, 0x0F]));
        b.fill(0x55, HEADER_GAP);
        b.fill(sync, 5);
        let mut blk = Vec::with_capacity(260);
        blk.push(if e == err::DATA_NOT_FOUND { 0x00 } else { 0x07 });
        blk.extend_from_slice(data);
        let mut dchk = data.iter().fold(0u8, |a, &x| a ^ x);
        if e == err::DATA_CHECKSUM { dchk ^= 0xFF; }
        blk.extend_from_slice(&[dchk, 0, 0]);
        b.put(&gcr_encode(&blk));
        b.fill(0x55, gap);
    }
    b.out.truncate(total);
    let rest = total - b.out.len();
    b.fill(0x55, rest);
    Track { data: b.out, speed: zone }
}

fn d64_layout(len: usize) -> Option<(u8, bool)> {
    for &tracks in &[35u8, 40, 42] {
        let secs: usize = (1..=tracks).map(|t| sectors_per_track(t) as usize).sum();
        if len == secs * 256 { return Some((tracks, false)); }
        if len == secs * 257 { return Some((tracks, true)); }
    }
    None
}

fn sector_index(track: u8, sector: u8) -> usize {
    (1..track).map(|t| sectors_per_track(t) as usize).sum::<usize>() + sector as usize
}

/// Converts a D64 image into GCR tracks.
pub fn d64_to_disk(data: &[u8]) -> Result<Disk, DiskError> {
    let (tracks, has_err) = d64_layout(data.len()).ok_or(DiskError::BadSize)?;
    let total: usize = (1..=tracks).map(|t| sectors_per_track(t) as usize).sum();
    let bam = sector_index(18, 0) * 256;
    let id = (data[bam + 0xA2], data[bam + 0xA3]);
    let mut disk = Disk::default();
    // Track skew as a DOS format produces it (VICE fsimage_read_dxx_image): each track starts
    // where the head is after writing the previous one plus the time for the step.
    let mut skew = 0usize;
    for t in 1..=tracks {
        let n = sectors_per_track(t) as usize;
        let first = sector_index(t, 0);
        let mut secs = vec![[0u8; 256]; n];
        let mut errs = vec![err::OK; n];
        for s in 0..n {
            secs[s].copy_from_slice(&data[(first + s) * 256..(first + s + 1) * 256]);
            if has_err { errs[s] = data[total * 256 + first + s]; }
        }
        let mut tr = encode_track(t, &secs, &errs, id);
        let size = tr.data.len();
        let gap = ZONE_GAP[zone_for_track(t) as usize];
        skew += n * (10 + HEADER_GAP + 5 + 325 + 5 + gap) - gap;
        skew += size * 100 / 270;
        skew %= size;
        tr.data.rotate_right(skew);
        disk.tracks[(t as usize - 1) * 2] = tr;
    }
    Ok(disk)
}

/// Result of decoding one sector from a GCR track.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct DecodedSector { pub data: [u8; 256], pub error: u8 }

/// Positions (bit index of first bit after the sync mark) of all syncs on the track, ascending.
pub fn find_syncs(t: &Track) -> Vec<u32> {
    let len = t.len_bits();
    let mut out = Vec::new();
    if len < 16 { return out; }
    // Count the ones run leading into position 0 so wrap-around syncs are found.
    let mut run = 0u32;
    let mut i = len;
    while i > 0 && run < len { i -= 1; if t.bit(i) == 1 { run += 1 } else { break } }
    if run >= len { return out; } // all ones: endless sync
    for p in 0..len {
        if t.bit(p) == 1 { run += 1; } else {
            if run >= 10 { out.push(p); }
            run = 0;
        }
    }
    out
}

/// Decodes all sectors found on a track: map sector number -> result. Header decoded with expected track.
pub fn decode_track(t: &Track, track: u8, disk_id: Option<(u8, u8)>) -> Vec<Option<DecodedSector>> {
    let n = sectors_per_track(track) as usize;
    let mut res: Vec<Option<DecodedSector>> = vec![None; n];
    let syncs = find_syncs(t);
    let len = t.len_bits();
    for (k, &p) in syncs.iter().enumerate() {
        let hdr = match gcr_decode(&t.read_bytes(p, 10)) { Some(h) => h, None => continue };
        if hdr[0] != 0x08 || hdr[3] != track || hdr[2] as usize >= n { continue; }
        let s = hdr[2] as usize;
        if res[s].is_some() { continue; }
        let mut error = err::OK;
        if hdr[1] != hdr[2] ^ hdr[3] ^ hdr[4] ^ hdr[5] { error = err::HEADER_CHECKSUM; }
        else if let Some((id1, id2)) = disk_id { if hdr[5] != id1 || hdr[4] != id2 { error = err::ID_MISMATCH; } }
        // Data block: next sync, must follow within a short distance.
        if syncs.len() < 2 { continue; }
        let q = syncs[(k + 1) % syncs.len()];
        let dist = (q + len - p) % len;
        if dist > 80 * 8 { continue; }
        let blk = match gcr_decode(&t.read_bytes(q, 325)) { Some(b) => b, None => continue };
        if blk[0] != 0x07 { continue; }
        let mut data = [0u8; 256];
        data.copy_from_slice(&blk[1..257]);
        let c = data.iter().fold(0u8, |a, &x| a ^ x);
        if c != blk[257] && error == err::OK { error = err::DATA_CHECKSUM; }
        res[s] = Some(DecodedSector { data, error });
    }
    res
}

fn track_has_sector(d: &Disk, track: u8) -> bool {
    let i = (track as usize - 1) * 2;
    i < d.tracks.len() && decode_track(&d.tracks[i], track, None).iter().any(|s| s.is_some())
}

/// Decodes the disk back to a D64. None if any sector cannot be read.
pub fn disk_to_d64(d: &Disk) -> Option<Vec<u8>> {
    let tracks = if track_has_sector(d, 41) { 42 } else if track_has_sector(d, 36) { 40 } else { 35 };
    // Disk ID as the drive would see it: header of 18/0.
    let id = decode_track_header_id(&d.tracks[34]);
    let mut out = Vec::new();
    let mut errs = Vec::new();
    for t in 1..=tracks {
        let secs = decode_track(&d.tracks[(t as usize - 1) * 2], t, id);
        for s in secs {
            let s = s?;
            out.extend_from_slice(&s.data);
            errs.push(s.error);
        }
    }
    if errs.iter().any(|&e| e != err::OK) { out.extend_from_slice(&errs); }
    Some(out)
}

fn decode_track_header_id(t: &Track) -> Option<(u8, u8)> {
    for p in find_syncs(t) {
        if let Some(h) = gcr_decode(&t.read_bytes(p, 10)) {
            if h[0] == 0x08 && h[2] == 0 && h[3] == 18 { return Some((h[5], h[4])); }
        }
    }
    None
}

// ---------------------------------------------------------------- G64

const G64_SIG: &[u8; 8] = b"GCR-1541";

pub fn is_g64(data: &[u8]) -> bool { data.len() >= 8 && &data[..8] == G64_SIG }

fn rd32(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn g64_to_disk(data: &[u8]) -> Result<Disk, DiskError> {
    if !is_g64(data) { return Err(DiskError::UnknownFormat); }
    if data.len() < 12 { return Err(DiskError::BadSize); }
    let n = data[9] as usize;
    if data.len() < 12 + n * 8 { return Err(DiskError::BadSize); }
    let mut disk = Disk::default();
    for i in 0..n.min(HALF_TRACKS) {
        let off = rd32(data, 12 + i * 4).ok_or(DiskError::BadSize)? as usize;
        let speed = rd32(data, 12 + n * 4 + i * 4).ok_or(DiskError::BadSize)?;
        if off == 0 { continue; }
        let lb = data.get(off..off + 2).ok_or(DiskError::BadData)?;
        let len = u16::from_le_bytes([lb[0], lb[1]]) as usize;
        let body = data.get(off + 2..off + 2 + len).ok_or(DiskError::BadData)?;
        let speed = if speed <= 3 { speed as u8 } else { zone_for_track((i / 2 + 1) as u8) };
        disk.tracks[i] = Track { data: body.to_vec(), speed };
    }
    Ok(disk)
}

pub fn disk_to_g64(d: &Disk) -> Vec<u8> {
    let n = HALF_TRACKS;
    let max = d.tracks.iter().map(|t| t.data.len()).max().unwrap_or(0).max(G64_MAX_TRACK).min(0xFFFF);
    let mut out = Vec::new();
    out.extend_from_slice(G64_SIG);
    out.push(0);
    out.push(n as u8);
    out.extend_from_slice(&(max as u16).to_le_bytes());
    let base = 12 + n * 8;
    let mut offs = Vec::with_capacity(n);
    let mut pos = base;
    for t in &d.tracks {
        if t.is_empty() { offs.push(0u32) } else { offs.push(pos as u32); pos += 2 + max; }
    }
    for o in &offs { out.extend_from_slice(&o.to_le_bytes()); }
    for t in &d.tracks { out.extend_from_slice(&(t.speed as u32).to_le_bytes()); }
    for t in &d.tracks {
        if t.is_empty() { continue; }
        let len = t.data.len().min(max);
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&t.data[..len]);
        out.resize(out.len() + (max - len), 0);
    }
    out
}

/// Detects and converts any supported image.
pub fn load_image(data: &[u8]) -> Result<Disk, DiskError> {
    if is_g64(data) { return g64_to_disk(data); }
    if d64_layout(data.len()).is_some() { return d64_to_disk(data); }
    Err(DiskError::UnknownFormat)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total_secs(tracks: u8) -> usize { (1..=tracks).map(|t| sectors_per_track(t) as usize).sum() }

    pub fn make_d64(tracks: u8, errors: bool) -> Vec<u8> {
        let n = total_secs(tracks);
        let mut d = vec![0u8; n * 256];
        let mut x = 0x2468_ACE1u32;
        for b in d.iter_mut() { x ^= x << 13; x ^= x >> 17; x ^= x << 5; *b = x as u8; }
        let bam = sector_index(18, 0) * 256;
        d[bam + 0xA2] = 0x41;
        d[bam + 0xA3] = 0x42;
        if errors {
            let mut e = vec![err::OK; n];
            e[5] = err::DATA_CHECKSUM;
            e[30] = err::HEADER_CHECKSUM;
            e[n - 1] = err::ID_MISMATCH;
            d.extend(e);
        }
        d
    }

    #[test]
    fn gcr_roundtrip_all_bytes() {
        let src: Vec<u8> = (0..=255u8).collect();
        let g = gcr_encode(&src);
        assert_eq!(g.len(), 320);
        assert_eq!(gcr_decode(&g).unwrap(), src);
        assert_eq!(gcr_encode(&[0x08, 0, 0, 0])[0], 0x52);
        assert_eq!(gcr_encode(&[0x07, 0, 0, 0])[0], 0x55);
        assert!(gcr_decode(&[0, 0, 0, 0, 0]).is_none());
        // every code has at most 2 zeros in a row and no more than 8 ones in a row
        let all = gcr_encode(&[0xFF; 4]);
        assert_eq!(all, vec![0xAD, 0x6B, 0x5A, 0xD6, 0xB5]);
    }

    #[test]
    fn d64_roundtrip_all_sizes() {
        for tracks in [35u8, 40, 42] {
            for errors in [false, true] {
                let d = make_d64(tracks, errors);
                let disk = load_image(&d).unwrap();
                assert_eq!(disk_to_d64(&disk).unwrap(), d, "{tracks} {errors}");
            }
        }
    }

    #[test]
    fn track_layout_per_zone() {
        let disk = load_image(&make_d64(40, false)).unwrap();
        for t in 1..=40u8 {
            let tr = &disk.tracks[(t as usize - 1) * 2];
            assert_eq!(tr.data.len(), ZONE_BYTES[zone_for_track(t) as usize]);
            assert_eq!(tr.speed, zone_for_track(t));
            assert_eq!(find_syncs(tr).len(), 2 * sectors_per_track(t) as usize);
            let secs = decode_track(tr, t, None);
            assert_eq!(secs.len(), sectors_per_track(t) as usize);
            assert!(secs.iter().all(|s| s.is_some()));
            assert!(disk.tracks[(t as usize - 1) * 2 + 1].is_empty());
        }
        assert_eq!([7692, 7142, 6666, 6250], [ZONE_BYTES[3], ZONE_BYTES[2], ZONE_BYTES[1], ZONE_BYTES[0]]);
        assert_eq!((1..=35).map(sectors_per_track).map(|x| x as u32).sum::<u32>(), 683);
    }

    #[test]
    fn unreadable_errors_export_none() {
        for code in [err::HEADER_NOT_FOUND, err::NO_SYNC, err::DATA_NOT_FOUND] {
            let mut d = make_d64(35, true);
            let n = total_secs(35);
            d[n * 256 + 100] = code;
            let disk = load_image(&d).unwrap();
            assert!(disk_to_d64(&disk).is_none(), "code {code}");
        }
    }

    #[test]
    fn error_codes_as_vice() {
        // scanner35e: codes VICE cannot represent (24, 74, ...) leave the sector readable.
        let n = total_secs(35);
        let mut d = make_d64(35, false);
        let mut e = vec![err::OK; n];
        for (i, code) in [err::DECODE, err::NOT_READY, 7, 8, 10, 12].into_iter().enumerate() { e[i * 3] = code; }
        d.extend(e);
        let disk = load_image(&d).unwrap();
        assert_eq!(disk_to_d64(&disk).unwrap(), make_d64(35, false));
    }

    #[test]
    fn d64_tracks_are_skewed() {
        // skew1: like a DOS format, sector 0 of each track starts at a different angle.
        let disk = load_image(&make_d64(35, false)).unwrap();
        let mut starts = vec![];
        for t in 1..=35u8 {
            let tr = &disk.tracks[(t as usize - 1) * 2];
            let p = find_syncs(tr).into_iter().find(|&p| {
                let h = gcr_decode(&tr.read_bytes(p, 10)).unwrap();
                h[0] == 0x08 && h[2] == 0
            }).unwrap();
            starts.push(p as f64 / tr.len_bits() as f64);
        }
        // Track 1: 21 sectors of 362 bytes minus the last gap, plus 100/270 of a revolution.
        let t1 = ((21 * 362 - 8 + 7692 * 100 / 270) % 7692 + 5) as f64 * 8.0 / 61536.0;
        assert!((starts[0] - t1).abs() < 0.001, "{} {t1}", starts[0]);
        assert!(starts.windows(2).all(|w| (w[0] - w[1]).abs() > 0.01));
    }

    #[test]
    fn g64_roundtrip() {
        let disk = load_image(&make_d64(35, false)).unwrap();
        let g = disk_to_g64(&disk);
        assert_eq!(&g[..8], b"GCR-1541");
        let back = load_image(&g).unwrap();
        assert_eq!(back, disk);
        assert_eq!(disk_to_g64(&back), g);
        // custom half track with odd speed and length survives
        let mut d2 = disk.clone();
        d2.tracks[3] = Track { data: (0..5000).map(|i| i as u8).collect(), speed: 1 };
        d2.tracks[83] = Track { data: vec![0x55; 7928], speed: 0 };
        let g2 = disk_to_g64(&d2);
        assert_eq!(load_image(&g2).unwrap(), d2);
        assert_eq!(disk_to_d64(&load_image(&g2).unwrap()).unwrap(), make_d64(35, false));
    }

    #[test]
    fn malformed_images_do_not_panic() {
        assert_eq!(load_image(&[]), Err(DiskError::UnknownFormat));
        assert_eq!(load_image(&[1, 2, 3]), Err(DiskError::UnknownFormat));
        assert_eq!(load_image(b"GCR-1541"), Err(DiskError::BadSize));
        let mut g = disk_to_g64(&load_image(&make_d64(35, false)).unwrap());
        g[12] = 0xFF; g[13] = 0xFF; g[14] = 0xFF; g[15] = 0x7F;
        assert_eq!(load_image(&g), Err(DiskError::BadData));
        let g = disk_to_g64(&load_image(&make_d64(35, false)).unwrap());
        for cut in [9, 11, 12, 100, 400, 700, 5000, g.len() - 1] {
            let _ = load_image(&g[..cut]);
        }
        let mut x = 1u32;
        for len in [12usize, 64, 700, 20000] {
            let mut v = b"GCR-1541".to_vec();
            while v.len() < len { x ^= x << 13; x ^= x >> 17; x ^= x << 5; v.push(x as u8); }
            if let Ok(d) = load_image(&v) { let _ = disk_to_d64(&d); let _ = disk_to_g64(&d); }
        }
        // Random garbage tracks decode without panic
        let mut d = Disk::default();
        for (i, t) in d.tracks.iter_mut().enumerate() {
            t.data = (0..(i * 97 % 9000)).map(|k| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; (x as u8) | (k as u8 & 0x80) }).collect();
        }
        assert!(disk_to_d64(&d).is_none());
        let _ = disk_to_g64(&d);
    }
}
