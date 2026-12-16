//! Gemeinsame Typen aller Chip-Crates. Keine externen Abhaengigkeiten.

/// CPU-Bus: genau ein Zugriff pro Taktzyklus, auch Dummy-Zugriffe.
pub trait Bus {
    fn read(&mut self, addr: u16) -> u8;
    fn write(&mut self, addr: u16, val: u8);
}

/// Speichersicht des VIC-II.
pub trait VicMem {
    /// 14-Bit-Adresse; Bank und Zeichen-ROM-Einblendung erledigt der Aufrufer.
    fn vic_read(&mut self, addr: u16) -> u8;
    /// Farb-RAM, 10-Bit-Adresse, nur die unteren 4 Bit sind gueltig.
    fn color_read(&mut self, addr: u16) -> u8;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapError { TooShort, BadData }

/// Liest oder schreibt einen Zustand mit demselben Code in beide Richtungen.
pub struct Snapper<'a> {
    out: Option<&'a mut Vec<u8>>,
    inp: &'a [u8],
    pos: usize,
    err: Option<SnapError>,
}

impl<'a> Snapper<'a> {
    pub fn save(out: &'a mut Vec<u8>) -> Self { Self { out: Some(out), inp: &[], pos: 0, err: None } }
    pub fn load(inp: &'a [u8]) -> Self { Self { out: None, inp, pos: 0, err: None } }
    pub fn is_loading(&self) -> bool { self.out.is_none() }
    pub fn fail(&mut self, e: SnapError) { if self.err.is_none() { self.err = Some(e) } }
    pub fn error(&self) -> Option<SnapError> { self.err }
    pub fn finish(self) -> Result<(), SnapError> { self.err.map_or(Ok(()), Err) }
    /// Bytes verbleibend beim Laden.
    pub fn remaining(&self) -> usize { self.inp.len() - self.pos }
    pub fn bytes(&mut self, b: &mut [u8]) {
        if let Some(o) = self.out.as_mut() { o.extend_from_slice(b); return; }
        if self.err.is_some() { return; }
        if self.remaining() < b.len() { self.fail(SnapError::TooShort); return; }
        b.copy_from_slice(&self.inp[self.pos..self.pos + b.len()]);
        self.pos += b.len();
    }
}

pub trait Snap { fn snap(&mut self, s: &mut Snapper); }

macro_rules! snap_num { ($($t:ty),*) => { $(impl Snap for $t {
    fn snap(&mut self, s: &mut Snapper) {
        let mut b = self.to_le_bytes();
        s.bytes(&mut b);
        if s.is_loading() && s.error().is_none() { *self = <$t>::from_le_bytes(b); }
    }
})* } }
snap_num!(u8, u16, u32, u64, i8, i16, i32, i64, f32, f64);

impl Snap for usize { fn snap(&mut self, s: &mut Snapper) { let mut v = *self as u64; v.snap(s); *self = v as usize; } }
impl Snap for bool { fn snap(&mut self, s: &mut Snapper) { let mut v = *self as u8; v.snap(s); *self = v != 0; } }
impl<T: Snap, const N: usize> Snap for [T; N] { fn snap(&mut self, s: &mut Snapper) { for x in self.iter_mut() { x.snap(s) } } }
impl<T: Snap> Snap for Box<T> { fn snap(&mut self, s: &mut Snapper) { (**self).snap(s) } }
impl<T: Snap + Default + Clone> Snap for Vec<T> {
    fn snap(&mut self, s: &mut Snapper) {
        let mut n = self.len() as u32;
        n.snap(s);
        if s.is_loading() {
            if s.error().is_some() { return; }
            if n as usize > s.remaining() { s.fail(SnapError::BadData); return; }
            self.clear();
            self.resize(n as usize, T::default());
        }
        for x in self.iter_mut() { x.snap(s) }
    }
}
impl<T: Snap + Default> Snap for Option<T> {
    fn snap(&mut self, s: &mut Snapper) {
        let mut some = self.is_some();
        some.snap(s);
        if s.is_loading() { *self = if some { Some(T::default()) } else { None }; }
        if let Some(x) = self { x.snap(s) }
    }
}

/// `impl_snap!(Typ { feld_a, feld_b });`
#[macro_export]
macro_rules! impl_snap { ($t:ty { $($f:ident),* $(,)? }) => {
    impl $crate::Snap for $t { fn snap(&mut self, s: &mut $crate::Snapper) { $( $crate::Snap::snap(&mut self.$f, s); )* } }
} }

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default, Clone, PartialEq, Debug)]
    struct A { x: u16, v: Vec<u8>, o: Option<u32>, b: bool, n: [i8; 3] }
    impl_snap!(A { x, v, o, b, n });
    #[test]
    fn roundtrip() {
        let mut a = A { x: 0x1234, v: vec![1, 2, 3], o: Some(7), b: true, n: [-1, 0, 1] };
        let mut buf = vec![];
        a.snap(&mut Snapper::save(&mut buf));
        let mut b = A::default();
        let mut s = Snapper::load(&buf);
        b.snap(&mut s);
        assert_eq!(s.finish(), Ok(()));
        assert_eq!(a, b);
        let mut s = Snapper::load(&buf[..4]);
        A::default().snap(&mut s);
        assert!(s.finish().is_err());
    }
}
