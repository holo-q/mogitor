//! Two-headed time: `Wall` for the wire / replay, `Mono` for decay math.
//!
//! Per ARCHITECTURE.md non-negotiable #12, these are never collapsed:
//! - All time on the wire is `Wall` (UTC `OffsetDateTime`, ns).
//! - Decay math (`Heat`, `Spark`) uses `Mono` (`std::time::Instant`).
//! - `Mono` is never serialized.

use std::time::{Duration, Instant};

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

/// Project an event's wall-clock timestamp onto the monotonic clock. Used by
/// the bin so `AppCore::apply` can fold heat / sparkline activity at the
/// event's *real* time, not at "now". This is load-bearing for ranking: a
/// snapshot-prologue `HeadMoved` whose `at` is the actual commit time
/// (months ago) maps to a `Mono` far in the past, which Heat decays to ~0
/// before adding — instead of every freshly-discovered worktree spiking
/// to +100 heat at startup.
///
/// Math: `event_mono = now_mono - (now_wall - event_wall)`. Saturates at the
/// initial `Instant` if subtraction would underflow (Mono can't go negative);
/// Heat's own `saturating_duration_since` then yields ~0 contribution, which
/// is the correct behaviour for ancient events.
pub fn wall_to_mono(event_wall: Wall, now_wall: Wall, now_mono: Mono) -> Mono {
    let gap = now_wall - event_wall; // time::Duration, can be negative
    let secs = gap.whole_seconds();
    if secs <= 0 {
        // Event is at or after `now_wall` (clock skew, future-dated commits).
        // Treat as live: monotonic = now.
        return now_mono;
    }
    now_mono
        .checked_sub(Duration::from_secs(secs as u64))
        .unwrap_or_else(|| {
            // Underflow: event is older than the process's monotonic clock.
            // Pin to "ages ago" — Heat's saturating_duration_since(self.t) at
            // the next read will yield a huge dt and decay to ~0.
            now_mono
                .checked_sub(Duration::from_secs(60 * 60 * 24 * 365 * 10))
                .unwrap_or(now_mono)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Duration as TimeDuration;

    #[test]
    fn live_event_maps_to_now() {
        let now_w = now_wall();
        let now_m = now_mono();
        let mapped = wall_to_mono(now_w, now_w, now_m);
        assert_eq!(mapped, now_m);
    }

    #[test]
    fn old_event_maps_to_past() {
        let now_w = now_wall();
        let now_m = now_mono();
        let old = now_w - TimeDuration::seconds(30);
        let mapped = wall_to_mono(old, now_w, now_m);
        assert!(mapped < now_m);
        assert!(now_m.duration_since(mapped) >= Duration::from_secs(29));
    }

    #[test]
    fn future_event_clamped_to_now() {
        let now_w = now_wall();
        let now_m = now_mono();
        let fut = now_w + TimeDuration::seconds(60);
        let mapped = wall_to_mono(fut, now_w, now_m);
        assert_eq!(mapped, now_m);
    }
}
