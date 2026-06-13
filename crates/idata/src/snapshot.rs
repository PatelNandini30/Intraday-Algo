//! `ITDS2` binary day-snapshot format: a memory-mapped, full-chain per-day file
//! holding the real spot OHLC and every option's (Close/High/Low/Volume) per
//! minute, plus per-minute ATM. Read-only file-backed mmap = kernel-evictable
//! (OOM-safety Layer 1).
//!
//! TODO(Phase 1): define the header + columnar body layout and the writer/
//! mmap-reader. The legacy `ITDS` format (ATM±5) is the reference; this v2
//! stores the full chain.

/// Magic bytes at offset 0 of an `ITDS2` snapshot.
pub const MAGIC: &[u8; 4] = b"ITD2";
pub const VERSION: u8 = 2;
