//! Memory-bounded, mmap-backed day loader. Maps the current day's `ITDS2`
//! snapshot on demand and unmaps least-recently-used days once a byte cap is
//! exceeded (OOM-safety Layers 1–2). Optimizer threads share one read-only map.
//!
//! TODO(Phase 1): implement the LRU of mmapped days + the `DayView` accessor the
//! engine consumes (O(1) array indexing into the chain).

/// Default cap on simultaneously-mapped snapshot bytes before LRU eviction.
pub const DEFAULT_MMAP_CAP_BYTES: usize = 512 * 1024 * 1024;
