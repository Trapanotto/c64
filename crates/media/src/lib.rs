//! c64-media: parsers for C64 media files (PRG, P00, T64, D64, G64, CRT).
//!
//! No dependencies. Every function accepts arbitrary bytes and never panics:
//! all access goes through `get()` and index arithmetic is checked.

#![forbid(unsafe_code)]

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Prg,
    P00,
    T64,
    D64,
    G64,
    Crt,
    Unknown,
}

/// One directory entry. `name` is PETSCII without trailing padding.
/// `kind`: 0 DEL, 1 SEQ, 2 PRG, 3 USR, 4 REL (T64 entries are reported as PRG).
/// `index` counts the listed entries (unused slots are not counted).
#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub name: Vec<u8>,
    pub kind: u8,
    pub blocks: u16,
    pub index: usize,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Chip {
    pub bank: u16,
    pub addr: u16,
    /// true for ROM (chip types 0 and 2), false for RAM (type 1).
    pub rom: bool,
    /// May be shorter than the chip size or empty if the file does not carry the data.
    pub data: Vec<u8>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Crt {
    pub hw: u16,
    /// EXROM line, true = high.
    pub exrom: bool,
    /// GAME line, true = high.
    pub game: bool,
    pub name: String,
    pub chips: Vec<Chip>,
}

// ---------------------------------------------------------------------------
// Helpers (all bounds-checked)
// ---------------------------------------------------------------------------

fn sub(d: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    d.get(at..at.checked_add(len)?)
}

fn byte(d: &[u8], at: usize) -> u8 {
    d.get(at).copied().unwrap_or(0)
}

fn array<const N: usize>(d: &[u8], at: usize) -> Option<[u8; N]> {
    <[u8; N]>::try_from(sub(d, at, N)?).ok()
}

fn le16(d: &[u8], at: usize) -> Option<u16> {
    array::<2>(d, at).map(u16::from_le_bytes)
}

fn le32(d: &[u8], at: usize) -> Option<u32> {
    array::<4>(d, at).map(u32::from_le_bytes)
}

fn be16(d: &[u8], at: usize) -> Option<u16> {
    array::<2>(d, at).map(u16::from_be_bytes)
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    array::<4>(d, at).map(u32::from_be_bytes)
}

/// Copy of `v` without trailing bytes that are in `pads`.
fn trim_pad(v: &[u8], pads: &[u8]) -> Vec<u8> {
    let end = v
        .iter()
        .rposition(|c| !pads.contains(c))
        .map_or(0, |p| p + 1);
    v.get(..end).unwrap_or(&[]).to_vec()
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

/// Detects the format. Magic bytes first, then D64 by file size, then the extension.
pub fn detect(name: &str, data: &[u8]) -> Kind {
    if data.starts_with(b"C64-TAPE-RAW") {
        return Kind::Unknown;
    }
    if data.starts_with(b"C64 CARTRIDGE   ") {
        return Kind::Crt;
    }
    if data.starts_with(b"GCR-1541") {
        return Kind::G64;
    }
    if data.starts_with(b"C64File") {
        return Kind::P00;
    }
    if t64_header_ok(data) {
        return Kind::T64;
    }
    match data.len() {
        174_848 | 175_531 | 196_608 | 197_376 => return Kind::D64,
        _ => {}
    }
    by_extension(name)
}

fn by_extension(name: &str) -> Kind {
    let base = name
        .rsplit(|c: char| c == '/' || c == '\\')
        .next()
        .unwrap_or(name);
    let Some(dot) = base.rfind('.') else {
        return Kind::Unknown;
    };
    let ext = base.get(dot + 1..).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "prg" => Kind::Prg,
        "p00" => Kind::P00,
        "t64" => Kind::T64,
        "d64" => Kind::D64,
        "g64" => Kind::G64,
        "crt" => Kind::Crt,
        _ => Kind::Unknown,
    }
}

// ---------------------------------------------------------------------------
// D64
// ---------------------------------------------------------------------------

const SECTOR: usize = 256;
/// Sectors on a 40-track disk; bounds the per-chain "visited" table.
const D64_SECTOR_COUNT: usize = 768;

fn sectors_on_track(track: usize) -> Option<usize> {
    match track {
        1..=17 => Some(21),
        18..=24 => Some(19),
        25..=30 => Some(18),
        31..=40 => Some(17),
        _ => None,
    }
}

/// Zero-based sector number across the whole disk, None for an invalid track/sector.
fn d64_sector_no(track: u8, sector: u8) -> Option<usize> {
    let track = track as usize;
    let sector = sector as usize;
    if sectors_on_track(track)? <= sector {
        return None;
    }
    let mut n = 0usize;
    for t in 1..track {
        n = n.checked_add(sectors_on_track(t)?)?;
    }
    n.checked_add(sector)
}

fn d64_sector(data: &[u8], track: u8, sector: u8) -> Option<&[u8]> {
    let off = d64_sector_no(track, sector)?.checked_mul(SECTOR)?;
    sub(data, off, SECTOR)
}

struct RawEntry {
    entry: Entry,
    track: u8,
    sector: u8,
}

/// Disk name and all listed directory entries; follows the directory chain from 18/1.
fn d64_dir(data: &[u8]) -> Option<(Vec<u8>, Vec<RawEntry>)> {
    let bam = d64_sector(data, 18, 0)?;
    let name = trim_pad(sub(bam, 0x90, 16)?, &[0xA0]);

    let mut out: Vec<RawEntry> = Vec::new();
    let mut seen = [false; D64_SECTOR_COUNT];
    let (mut track, mut sector) = (18u8, 1u8);
    loop {
        let no = d64_sector_no(track, sector)?;
        let slot = seen.get_mut(no)?;
        if *slot {
            return None; // cyclic chain
        }
        *slot = true;

        let sec = d64_sector(data, track, sector)?;
        for i in 0..8usize {
            let base = i * 32;
            let typ = byte(sec, base + 2);
            if typ == 0 {
                continue;
            }
            let index = out.len();
            out.push(RawEntry {
                entry: Entry {
                    name: trim_pad(sub(sec, base + 5, 16).unwrap_or(&[]), &[0xA0]),
                    kind: typ & 7,
                    blocks: le16(sec, base + 30).unwrap_or(0),
                    index,
                },
                track: byte(sec, base + 3),
                sector: byte(sec, base + 4),
            });
        }

        let (next_track, next_sector) = (byte(sec, 0), byte(sec, 1));
        if next_track == 0 {
            break;
        }
        track = next_track;
        sector = next_sector;
    }
    Some((name, out))
}

/// Disk name (padding $A0 removed) and listed entries.
pub fn d64_directory(data: &[u8]) -> Option<(Vec<u8>, Vec<Entry>)> {
    let (name, raw) = d64_dir(data)?;
    Some((name, raw.into_iter().map(|r| r.entry).collect()))
}

/// File contents including the 2-byte load address. `index` is the listed entry index.
pub fn d64_file(data: &[u8], index: usize) -> Option<Vec<u8>> {
    let (_, raw) = d64_dir(data)?;
    let r = raw.get(index)?;
    d64_chain(data, r.track, r.sector)
}

fn d64_chain(data: &[u8], mut track: u8, mut sector: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut seen = [false; D64_SECTOR_COUNT];
    loop {
        let no = d64_sector_no(track, sector)?;
        let slot = seen.get_mut(no)?;
        if *slot {
            return None; // cyclic chain
        }
        *slot = true;

        let sec = d64_sector(data, track, sector)?;
        let (next_track, next_sector) = (byte(sec, 0), byte(sec, 1));
        if next_track == 0 {
            // Last sector: second byte is the index of the last used byte (inclusive).
            let last = next_sector as usize;
            if last >= 2 {
                out.extend_from_slice(sub(sec, 2, last - 1)?);
            }
            return Some(out);
        }
        out.extend_from_slice(sec.get(2..)?);
        track = next_track;
        sector = next_sector;
    }
}

// ---------------------------------------------------------------------------
// T64
// ---------------------------------------------------------------------------

const T64_HDR: usize = 64;
const T64_REC: usize = 32;

fn t64_header_ok(data: &[u8]) -> bool {
    data.len() >= T64_HDR && data.starts_with(b"C64") && le16(data, 34).unwrap_or(0) >= 1
}

struct T64Rec {
    start: u16,
    end: u16,
    off: usize,
    name: Vec<u8>,
}

/// Used records (type != 0) within the slots given by the header and the file length.
fn t64_records(data: &[u8]) -> Option<Vec<T64Rec>> {
    if !t64_header_ok(data) {
        return None;
    }
    let max = le16(data, 34)? as usize;
    let avail = (data.len() - T64_HDR) / T64_REC;
    let mut out = Vec::new();
    for i in 0..max.min(avail) {
        let base = T64_HDR + i * T64_REC;
        if byte(data, base) == 0 {
            continue;
        }
        out.push(T64Rec {
            start: le16(data, base + 2).unwrap_or(0),
            end: le16(data, base + 4).unwrap_or(0),
            off: le32(data, base + 8).unwrap_or(0) as usize,
            name: trim_pad(sub(data, base + 16, 16).unwrap_or(&[]), b" \0"),
        });
    }
    Some(out)
}

/// Raw data of a record. The end address is trusted only when it is above the start
/// address and the data does not reach past the next record's data offset or end of file
/// (many T64 files carry a wrong end address such as $C3C6).
fn t64_body<'a>(data: &'a [u8], recs: &[T64Rec], r: &T64Rec) -> Option<&'a [u8]> {
    let next = recs
        .iter()
        .map(|x| x.off)
        .filter(|&o| o > r.off)
        .min()
        .unwrap_or(data.len())
        .min(data.len());
    let avail = next.saturating_sub(r.off);
    let want = if r.end > r.start {
        (r.end - r.start) as usize
    } else {
        avail
    };
    sub(data, r.off, want.min(avail))
}

/// Listed entries: name, kind (always 2 = PRG), blocks (254 bytes each).
pub fn t64_directory(data: &[u8]) -> Option<Vec<Entry>> {
    let recs = t64_records(data)?;
    Some(
        recs.iter()
            .enumerate()
            .map(|(index, r)| {
                let len = t64_body(data, &recs, r).map_or(0, |b| b.len());
                let blocks = (len.saturating_add(253) / 254).min(u16::MAX as usize) as u16;
                Entry {
                    name: r.name.clone(),
                    kind: 2,
                    blocks,
                    index,
                }
            })
            .collect(),
    )
}

/// Load address (2 bytes, little endian) followed by the data. `index` is the listed entry index.
pub fn t64_file(data: &[u8], index: usize) -> Option<Vec<u8>> {
    let recs = t64_records(data)?;
    let r = recs.get(index)?;
    let body = t64_body(data, &recs, r)?;
    let mut out = Vec::with_capacity(body.len() + 2);
    out.extend_from_slice(&r.start.to_le_bytes());
    out.extend_from_slice(body);
    Some(out)
}

// ---------------------------------------------------------------------------
// P00
// ---------------------------------------------------------------------------

const P00_HDR: usize = 26;

/// PRG data (starting with the load address) of a P00 container.
pub fn p00_prg(data: &[u8]) -> Option<Vec<u8>> {
    if !data.starts_with(b"C64File") {
        return None;
    }
    Some(data.get(P00_HDR..)?.to_vec())
}

// ---------------------------------------------------------------------------
// CRT
// ---------------------------------------------------------------------------

const CRT_MAGIC: &[u8] = b"C64 CARTRIDGE   ";
const CHIP_HDR: usize = 16;

/// Cartridge image. Chip types: 0 ROM, 1 RAM, 2 flash (ROM and flash count as `rom`).
pub fn parse_crt(data: &[u8]) -> Option<Crt> {
    if !data.starts_with(CRT_MAGIC) {
        return None;
    }
    let hdr_len = be32(data, 16)? as usize;
    if hdr_len < 0x20 || hdr_len > data.len() {
        return None;
    }
    let hw = be16(data, 22)?;
    let exrom = byte(data, 24) != 0;
    let game = byte(data, 25) != 0;

    let name_raw = sub(data, 32, (data.len().min(64)).saturating_sub(32)).unwrap_or(&[]);
    let name_len = name_raw
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(name_raw.len());
    let name = String::from_utf8_lossy(name_raw.get(..name_len).unwrap_or(&[])).into_owned();

    let mut chips = Vec::new();
    let mut pos = hdr_len;
    while data.get(pos..).is_some_and(|r| r.starts_with(b"CHIP")) {
        let Some(h) = sub(data, pos, CHIP_HDR) else {
            break;
        };
        let total = be32(h, 4).unwrap_or(0) as usize;
        if total < CHIP_HDR {
            break;
        }
        let ctype = be16(h, 8).unwrap_or(0);
        let bank = be16(h, 10).unwrap_or(0);
        let addr = be16(h, 12).unwrap_or(0);
        let size = be16(h, 14).unwrap_or(0) as usize;
        let body = data.get(pos.saturating_add(CHIP_HDR)..).unwrap_or(&[]);
        let take = size.min(body.len());
        chips.push(Chip {
            bank,
            addr,
            rom: ctype == 0 || ctype == 2,
            data: body.get(..take).unwrap_or(&[]).to_vec(),
        });
        match pos.checked_add(total) {
            Some(next) => pos = next,
            None => break,
        }
    }

    Some(Crt {
        hw,
        exrom,
        game,
        name,
        chips,
    })
}

// ---------------------------------------------------------------------------
// PETSCII
// ---------------------------------------------------------------------------

/// Unshifted PETSCII to readable Unicode. Unmapped codes become '·'.
pub fn petscii_to_string(b: &[u8]) -> String {
    b.iter()
        .map(|&c| match c {
            0x5C => '£',
            0x5E => '↑',
            0x5F => '←',
            0x20..=0x5F => c as char,
            0xC1..=0xDA => (c - 0x80) as char,
            _ => '·',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- synthetic image builders -----

    fn sec_mut(img: &mut [u8], track: u8, sector: u8) -> &mut [u8] {
        let off = d64_sector_no(track, sector).unwrap() * SECTOR;
        &mut img[off..off + SECTOR]
    }

    /// Fills `dst` with `s`, padded with $A0.
    fn fill_name(dst: &mut [u8], s: &[u8]) {
        for (i, d) in dst.iter_mut().enumerate() {
            *d = s.get(i).copied().unwrap_or(0xA0);
        }
    }

    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    /// Payload of HELLO: 523 bytes spread over 1/0, 1/5, 2/0.
    fn hello_payload() -> Vec<u8> {
        pattern(254 + 254 + 15)
    }

    /// D64 with BAM, a directory chain 18/1 -> 18/4, and two files:
    /// HELLO (PRG, 3 sectors across tracks 1 and 2) and ZWEI (SEQ, one sector).
    fn d64_sample() -> Vec<u8> {
        let mut img = vec![0u8; 174_848];
        {
            let bam = sec_mut(&mut img, 18, 0);
            bam[0] = 18;
            bam[1] = 1;
            bam[2] = 0x41;
            fill_name(&mut bam[0x90..0xA0], b"TEST DISK");
        }
        {
            let d = sec_mut(&mut img, 18, 1);
            d[0] = 18;
            d[1] = 4;
            // entry 0: PRG HELLO, starts at 1/0, 3 blocks
            d[2] = 0x82;
            d[3] = 1;
            d[4] = 0;
            fill_name(&mut d[5..21], b"HELLO");
            d[30] = 3;
            // entry 1: unused (type 0), skipped
            // entry 2: SEQ ZWEI (closed), starts at 3/0, 1 block
            d[66] = 0x81;
            d[67] = 3;
            d[68] = 0;
            fill_name(&mut d[69..85], b"ZWEI");
            d[94] = 1;
        }
        {
            let d = sec_mut(&mut img, 18, 4);
            d[0] = 0;
            d[1] = 0xFF;
            // entry 0: PRG LAST, starts at 4/0, 1 block
            d[2] = 0x82;
            d[3] = 4;
            d[4] = 0;
            fill_name(&mut d[5..21], b"LAST");
            d[30] = 1;
        }
        let payload = hello_payload();
        {
            let s = sec_mut(&mut img, 1, 0);
            s[0] = 1;
            s[1] = 5;
            s[2..256].copy_from_slice(&payload[0..254]);
        }
        {
            let s = sec_mut(&mut img, 1, 5);
            s[0] = 2;
            s[1] = 0;
            s[2..256].copy_from_slice(&payload[254..508]);
        }
        {
            let s = sec_mut(&mut img, 2, 0);
            s[0] = 0;
            s[1] = 16; // last used byte, inclusive: bytes 2..=16 = 15 bytes
            s[2..17].copy_from_slice(&payload[508..523]);
        }
        {
            let s = sec_mut(&mut img, 3, 0);
            s[0] = 0;
            s[1] = 5; // bytes 2..=5
            s[2..6].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        }
        img
    }

    /// T64 with header max=3, used=2 and one free record.
    /// ONE: wrong end address $C3C6, 20 bytes; TWO: wrong end address, last record, 8 bytes.
    fn t64_sample() -> Vec<u8> {
        let body_one: Vec<u8> = (0..20).map(|i| 0x10 + i as u8).collect();
        let body_two: Vec<u8> = (0..8).map(|i| 0xC0 + i as u8).collect();
        let off_one = 160usize;
        let off_two = off_one + body_one.len();
        let len = off_two + body_two.len();
        let mut t = vec![0u8; len];
        let mut desc = [b' '; 32];
        desc[..20].copy_from_slice(b"C64S tape image file");
        t[..32].copy_from_slice(&desc);
        t[32] = 1;
        t[34..36].copy_from_slice(&3u16.to_le_bytes());
        t[36..38].copy_from_slice(&2u16.to_le_bytes());

        let rec = |t: &mut Vec<u8>, i: usize, start: u16, end: u16, off: usize, name: &[u8]| {
            let base = 64 + i * 32;
            t[base] = 1;
            t[base + 1] = 0x82;
            t[base + 2..base + 4].copy_from_slice(&start.to_le_bytes());
            t[base + 4..base + 6].copy_from_slice(&end.to_le_bytes());
            t[base + 8..base + 12].copy_from_slice(&(off as u32).to_le_bytes());
            let mut n = [b' '; 16];
            n[..name.len()].copy_from_slice(name);
            t[base + 16..base + 32].copy_from_slice(&n);
        };
        rec(&mut t, 0, 0x0801, 0xC3C6, off_one, b"ONE");
        rec(&mut t, 1, 0xC000, 0xC3C6, off_two, b"TWO");
        // record 2 stays type 0 (free)
        t[off_one..off_two].copy_from_slice(&body_one);
        t[off_two..len].copy_from_slice(&body_two);
        t
    }

    /// CRT with header length $40, EXROM high, GAME low, two ROM banks, one RAM chip
    /// without data, and one flash chip with data.
    fn crt_sample() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(CRT_MAGIC);
        v.extend_from_slice(&0x40u32.to_be_bytes());
        v.extend_from_slice(&0x0100u16.to_be_bytes());
        v.extend_from_slice(&0u16.to_be_bytes()); // hardware type
        v.push(1); // EXROM
        v.push(0); // GAME
        v.extend_from_slice(&[0u8; 6]);
        let mut name = [0u8; 32];
        name[..9].copy_from_slice(b"TEST CART");
        v.extend_from_slice(&name);
        assert_eq!(v.len(), 0x40);

        crt_chip(&mut v, 0, 0, 0x8000, &vec![0xAA; 0x2000]);
        crt_chip(&mut v, 0, 1, 0x8000, &vec![0xBB; 0x2000]);
        crt_chip(&mut v, 1, 2, 0xA000, &[]); // RAM, no data
        crt_chip(&mut v, 2, 3, 0x8000, &[0x55; 16]); // flash
        v
    }

    fn crt_chip(v: &mut Vec<u8>, ctype: u16, bank: u16, addr: u16, data: &[u8]) {
        v.extend_from_slice(b"CHIP");
        v.extend_from_slice(&((16 + data.len()) as u32).to_be_bytes());
        v.extend_from_slice(&ctype.to_be_bytes());
        v.extend_from_slice(&bank.to_be_bytes());
        v.extend_from_slice(&addr.to_be_bytes());
        v.extend_from_slice(&(data.len() as u16).to_be_bytes());
        v.extend_from_slice(data);
    }

    /// P00 with a 26-byte header and a PRG body.
    fn p00_sample() -> Vec<u8> {
        let mut v = b"C64File\0".to_vec();
        let mut name = [0u8; 16];
        name[..4].copy_from_slice(b"TEST");
        v.extend_from_slice(&name);
        v.extend_from_slice(&[0, 0]);
        assert_eq!(v.len(), 26);
        v.extend_from_slice(&[0x01, 0x08, 0x0B, 0x08, 0x0A, 0x00, 0x9E]);
        v
    }

    // ----- tests -----

    #[test]
    fn detect_magic_first() {
        assert_eq!(detect("x.prg", b"C64-TAPE-RAW\0\0\0\0"), Kind::Unknown);
        assert_eq!(detect("x.d64", &crt_sample()), Kind::Crt);
        assert_eq!(detect("x.txt", b"GCR-1541\x00\x00"), Kind::G64);
        assert_eq!(detect("x.bin", &p00_sample()), Kind::P00);
        assert_eq!(detect("x.bin", &t64_sample()), Kind::T64);
        assert_eq!(detect("x.t64", b"C64 garbage"), Kind::T64); // no valid header: extension
    }

    #[test]
    fn detect_d64_by_size() {
        for n in [174_848usize, 175_531, 196_608, 197_376] {
            assert_eq!(detect("x.bin", &vec![0u8; n]), Kind::D64);
        }
        assert_eq!(detect("x.bin", &vec![0u8; 174_849]), Kind::Unknown);
    }

    #[test]
    fn detect_extension_case_insensitive() {
        assert_eq!(detect("GAME.PRG", &[1, 2, 3]), Kind::Prg);
        assert_eq!(detect("a.P00", &[1]), Kind::P00);
        assert_eq!(detect("a.t64", &[1]), Kind::T64);
        assert_eq!(detect("dir/x.D64", &[1]), Kind::D64);
        assert_eq!(detect("x.g64", &[1]), Kind::G64);
        assert_eq!(detect("x.CRT", &[1]), Kind::Crt);
        assert_eq!(detect("x.txt", &[1]), Kind::Unknown);
        assert_eq!(detect("noext", &[1]), Kind::Unknown);
        assert_eq!(detect("", &[]), Kind::Unknown);
    }

    #[test]
    fn d64_directory_lists_entries() {
        let img = d64_sample();
        let (name, entries) = d64_directory(&img).unwrap();
        assert_eq!(name, b"TEST DISK".to_vec());
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name, b"HELLO".to_vec());
        assert_eq!(entries[0].kind, 2);
        assert_eq!(entries[0].blocks, 3);
        assert_eq!(entries[0].index, 0);
        assert_eq!(entries[1].name, b"ZWEI".to_vec());
        assert_eq!(entries[1].kind, 1);
        assert_eq!(entries[1].blocks, 1);
        assert_eq!(entries[1].index, 1);
        assert_eq!(entries[2].name, b"LAST".to_vec());
        assert_eq!(entries[2].index, 2);
    }

    #[test]
    fn d64_deleted_type_is_masked() {
        let mut img = d64_sample();
        sec_mut(&mut img, 18, 1)[66] = 0x80; // closed DEL
        let (_, entries) = d64_directory(&img).unwrap();
        assert_eq!(entries[1].kind, 0);
    }

    #[test]
    fn d64_file_multi_sector() {
        let img = d64_sample();
        let mut expected = vec![];
        expected.extend_from_slice(&hello_payload());
        assert_eq!(d64_file(&img, 0).unwrap(), expected);
        assert_eq!(d64_file(&img, 1).unwrap(), vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(d64_file(&img, 3), None);
    }

    #[test]
    fn d64_cyclic_file_chain_terminates() {
        let mut img = d64_sample();
        // 1/5 points back to 1/0: 1/0 -> 1/5 -> 1/0 ...
        let s = sec_mut(&mut img, 1, 5);
        s[0] = 1;
        s[1] = 0;
        assert_eq!(d64_file(&img, 0), None);
        // a sector pointing to itself
        let s = sec_mut(&mut img, 3, 0);
        s[0] = 3;
        s[1] = 0;
        assert_eq!(d64_file(&img, 1), None);
    }

    #[test]
    fn d64_cyclic_directory_chain_terminates() {
        let mut img = d64_sample();
        let d = sec_mut(&mut img, 18, 4);
        d[0] = 18;
        d[1] = 1; // back to 18/1
        assert_eq!(d64_directory(&img), None);
        assert_eq!(d64_file(&img, 0), None);
    }

    #[test]
    fn d64_invalid_track_sector_returns_none() {
        let base = d64_sample();

        let mut img = base.clone();
        sec_mut(&mut img, 18, 1)[3] = 0; // entry 0: track 0
        assert_eq!(d64_file(&img, 0), None);

        let mut img = base.clone();
        sec_mut(&mut img, 18, 1)[3] = 1;
        sec_mut(&mut img, 18, 1)[4] = 21; // sector 21 on track 1 does not exist
        assert_eq!(d64_file(&img, 0), None);

        let mut img = base.clone();
        sec_mut(&mut img, 18, 1)[3] = 41; // track 41
        assert_eq!(d64_file(&img, 0), None);

        let mut img = base.clone();
        sec_mut(&mut img, 18, 1)[0] = 45; // directory link to invalid track
        assert_eq!(d64_directory(&img), None);

        assert_eq!(d64_directory(&[0u8; 100]), None);
        assert_eq!(d64_file(&[], 0), None);
    }

    #[test]
    fn d64_sector_table() {
        assert_eq!(d64_sector_no(1, 0), Some(0));
        assert_eq!(d64_sector_no(2, 0), Some(21));
        assert_eq!(d64_sector_no(18, 0), Some(17 * 21));
        assert_eq!(d64_sector_no(18, 19), None);
        assert_eq!(d64_sector_no(25, 17), Some(357 + 133 + 17));
        assert_eq!(d64_sector_no(40, 16), Some(767));
        assert_eq!(d64_sector_no(40, 17), None);
        assert_eq!(d64_sector_no(0, 0), None);
        assert_eq!(d64_sector_no(41, 0), None);
    }

    #[test]
    fn t64_wrong_end_address_is_limited() {
        let img = t64_sample();
        let entries = t64_directory(&img).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, b"ONE".to_vec());
        assert_eq!(entries[1].name, b"TWO".to_vec());
        assert_eq!(entries[0].blocks, 1);
        assert_eq!(entries[1].index, 1);

        let one = t64_file(&img, 0).unwrap();
        assert_eq!(&one[..2], &[0x01, 0x08]);
        assert_eq!(one.len(), 2 + 20);
        assert_eq!(&one[2..], &(0..20).map(|i| 0x10 + i as u8).collect::<Vec<_>>()[..]);

        let two = t64_file(&img, 1).unwrap();
        assert_eq!(&two[..2], &[0x00, 0xC0]);
        assert_eq!(two.len(), 2 + 8); // up to EOF
        assert_eq!(t64_file(&img, 2), None);
    }

    #[test]
    fn t64_correct_end_address_is_used() {
        let mut img = t64_sample();
        // ONE: end = start + 5
        img[64 + 4..64 + 6].copy_from_slice(&0x0806u16.to_le_bytes());
        let one = t64_file(&img, 0).unwrap();
        assert_eq!(one.len(), 2 + 5);
    }

    #[test]
    fn t64_rejects_non_t64() {
        assert_eq!(t64_directory(b"C64"), None);
        assert_eq!(t64_directory(&[0u8; 64]), None);
        assert_eq!(t64_file(&[0u8; 200], 0), None);
    }

    #[test]
    fn p00_returns_prg() {
        let img = p00_sample();
        assert_eq!(p00_prg(&img).unwrap(), img[26..].to_vec());
        assert_eq!(p00_prg(b"C64File"), None);
        assert_eq!(p00_prg(&[0u8; 30]), None);
    }

    #[test]
    fn crt_two_banks() {
        let crt = parse_crt(&crt_sample()).unwrap();
        assert_eq!(crt.hw, 0);
        assert!(crt.exrom);
        assert!(!crt.game);
        assert_eq!(crt.name, "TEST CART");
        assert_eq!(crt.chips.len(), 4);

        assert_eq!(crt.chips[0].bank, 0);
        assert_eq!(crt.chips[0].addr, 0x8000);
        assert!(crt.chips[0].rom);
        assert_eq!(crt.chips[0].data, vec![0xAA; 0x2000]);

        assert_eq!(crt.chips[1].bank, 1);
        assert!(crt.chips[1].rom);
        assert_eq!(crt.chips[1].data, vec![0xBB; 0x2000]);

        assert_eq!(crt.chips[2].bank, 2);
        assert_eq!(crt.chips[2].addr, 0xA000);
        assert!(!crt.chips[2].rom);
        assert!(crt.chips[2].data.is_empty());

        assert_eq!(crt.chips[3].bank, 3);
        assert!(crt.chips[3].rom);
        assert_eq!(crt.chips[3].data, vec![0x55; 16]);
    }

    #[test]
    fn crt_truncated_chip_data_is_clipped() {
        let mut img = crt_sample();
        img.truncate(img.len() - 10);
        let crt = parse_crt(&img).unwrap();
        assert_eq!(crt.chips[3].data, vec![0x55; 6]);
    }

    #[test]
    fn crt_rejects_bad_header() {
        assert_eq!(parse_crt(b"C64 CARTRIDGE   "), None);
        let mut img = crt_sample();
        img[16..20].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        assert_eq!(parse_crt(&img), None);
    }

    #[test]
    fn petscii_mapping() {
        assert_eq!(petscii_to_string(b"HELLO 1"), "HELLO 1");
        assert_eq!(petscii_to_string(&[0x5C, 0x5E, 0x5F]), "£↑←");
        assert_eq!(petscii_to_string(&[0xC1, 0xDA]), "AZ");
        assert_eq!(petscii_to_string(&[0x41, 0x5A]), "AZ");
        assert_eq!(petscii_to_string(&[0x00, 0x7F, 0xA0, 0xFF]), "····");
        assert_eq!(petscii_to_string(&[]), "");
    }

    #[test]
    fn short_and_garbage_inputs_never_panic() {
        for len in 0..=300usize {
            for fill in [0x00u8, 0xFF, 0x43, 0xA0] {
                let v = vec![fill; len];
                let _ = detect("a.d64", &v);
                let _ = d64_directory(&v);
                let _ = d64_file(&v, 0);
                let _ = t64_directory(&v);
                let _ = t64_file(&v, 0);
                let _ = p00_prg(&v);
                let _ = parse_crt(&v);
                let _ = petscii_to_string(&v);
            }
        }
    }

    // ----- fuzz -----

    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: usize) -> usize {
            if n == 0 {
                0
            } else {
                (self.next_u64() % n as u64) as usize
            }
        }
    }

    const INTERESTING: [u8; 8] = [0x00, 0x01, 0x02, 0x12, 0x7F, 0x80, 0xA0, 0xFF];

    fn mutate(rng: &mut Rng, base: &[u8]) -> Vec<u8> {
        let mut v = base.to_vec();
        let ops = 1 + rng.below(6);
        for _ in 0..ops {
            match rng.below(7) {
                0 => {
                    if !v.is_empty() {
                        let i = rng.below(v.len());
                        v[i] ^= 1 << rng.below(8);
                    }
                }
                1 => {
                    if !v.is_empty() {
                        let i = rng.below(v.len());
                        v[i] = rng.next_u64() as u8;
                    }
                }
                2 => {
                    if !v.is_empty() {
                        let i = rng.below(v.len());
                        v[i] = INTERESTING[rng.below(INTERESTING.len())];
                    }
                }
                3 => {
                    if v.len() >= 2 {
                        let i = rng.below(v.len() - 1);
                        let val = (rng.next_u64() as u16).to_be_bytes();
                        v[i] = val[0];
                        v[i + 1] = val[1];
                    }
                }
                4 => {
                    let n = rng.below(v.len() + 1);
                    v.truncate(n);
                }
                5 => {
                    for _ in 0..rng.below(64) {
                        v.push(rng.next_u64() as u8);
                    }
                }
                _ => {
                    if !v.is_empty() {
                        let i = rng.below(v.len());
                        let n = rng.below(300);
                        for b in v.iter_mut().skip(i).take(n) {
                            *b = 0;
                        }
                    }
                }
            }
        }
        v
    }

    #[test]
    fn fuzz_mutated_images_never_panic() {
        let bases = [d64_sample(), t64_sample(), crt_sample(), p00_sample()];
        let names = ["a.d64", "b.t64", "c.crt", "d.p00", "e.prg", "f.g64", "noext"];
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for i in 0..20_000usize {
            let data = if i % 16 == 0 {
                let n = rng.below(300);
                (0..n).map(|_| rng.next_u64() as u8).collect()
            } else {
                mutate(&mut rng, &bases[i % bases.len()])
            };
            let name = names[rng.below(names.len())];
            let idx = rng.below(12);
            let cut = rng.below(data.len() + 1);

            let _ = detect(name, &data);
            let _ = d64_directory(&data);
            let _ = d64_file(&data, idx);
            let _ = t64_directory(&data);
            let _ = t64_file(&data, idx);
            let _ = p00_prg(&data);
            let _ = parse_crt(&data);
            let _ = petscii_to_string(&data[..cut]);
        }
    }

    #[test]
    fn unmutated_samples_parse() {
        assert!(d64_directory(&d64_sample()).is_some());
        assert!(t64_directory(&t64_sample()).is_some());
        assert!(parse_crt(&crt_sample()).is_some());
        assert!(p00_prg(&p00_sample()).is_some());
    }
}
