//! Two-headed time: `Wall` for the wire / replay, `Mono` for decay math.
//!
//! Per ARCHITECTURE.md non-negotiable #12, these are never collapsed:
//! - All time on the wire is `Wall` (UTC `OffsetDateTime`, ns).
//! - Decay math (`Heat`, `Spark`) uses `Mono` (`std::time::Instant`).
//! - `Mono` is never serialized.

use std::time::Instant;

use time::OffsetDateTime;

/// Wall-clock UTC. Serialized to JSONL.
pub type Wall = OffsetDateTime;

/// Monotonic clock. Used for decay math; never serialized.
pub type Mono = Instant;

#[inline]
pub fn now_wall() -> Wall {
    OffsetDateTime::now_utc()
}

#[inline]
pub fn now_mono() -> Mono {
    Instant::now()
}
