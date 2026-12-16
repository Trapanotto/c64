//! c64-drive: cycle-accurate Commodore 1541 (6502 + 2x 6522, GCR bitstream disk).
//!
//! Half track convention: `half_track()` returns 2..=85, track = half_track / 2 (36 = track 18).

pub mod disk;
pub mod drive;
pub mod head;
pub mod via;

pub use c64_cpu::Cpu;
pub use disk::DiskError;
pub use drive::Drive;
