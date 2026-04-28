//! Exponentially-decayed accumulator. Drives the leaderboard ranking.
//!
//! `Heat` is *projected state*, not an event. It is never serialized to JSONL.
//! Two operations:
//! - `add(weight, at)` — fold a new sample at monotonic time `at`.
//! - `now(at)` — read the current decayed value at monotonic time `at`.
//!
//! Both are O(1). No background ticker is needed; decay is computed on read.

use crate::time::Mono;

/// Decay constant. e-folding time of the heat signal.
pub const TAU_SECS: f64 = 90.0;

#[derive(Clone, Copy, Debug)]
pub struct Heat {
    value: f64,
    t: Mono,
}

impl Heat {
    pub fn new(now: Mono) -> Self {
        Self { value: 0.0, t: now }
    }

    /// Fold a sample of weight `w` at time `at`.
    pub fn add(&mut self, w: f64, at: Mono) {
        self.value = self.decay_to(at) + w;
        self.t = at;
    }

    /// Decayed value as of `now`. Pure read — does not mutate state.
    pub fn now(&self, now: Mono) -> f64 {
        self.decay_to(now)
    }

    fn decay_to(&self, target: Mono) -> f64 {
        let dt = target.saturating_duration_since(self.t).as_secs_f64();
        self.value * (-dt / TAU_SECS).exp()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn add_then_read_at_same_instant_is_weight() {
        let t0 = Mono::now();
        let mut h = Heat::new(t0);
        h.add(10.0, t0);
        let v = h.now(t0);
        assert!((v - 10.0).abs() < 1e-9);
    }

    #[test]
    fn decays_toward_zero() {
        let t0 = Mono::now();
        let mut h = Heat::new(t0);
        h.add(10.0, t0);
        let later = t0 + Duration::from_secs((TAU_SECS as u64) * 5);
        let v = h.now(later);
        assert!(v < 0.1, "expected near-zero, got {v}");
    }

    #[test]
    fn add_compounds_correctly() {
        let t0 = Mono::now();
        let mut h = Heat::new(t0);
        h.add(5.0, t0);
        h.add(5.0, t0);
        assert!((h.now(t0) - 10.0).abs() < 1e-9);
    }
}
