//! Compact ring buffer for sparkline rendering.
//!
//! Each bucket = one second. Capacity = N seconds of history.
//! `Spark` is *projected state*, not an event. Not serialized.

use std::time::Duration;

use crate::time::Mono;

#[derive(Clone, Debug)]
pub struct Spark<const N: usize> {
    buckets: [u32; N],
    head: usize,
    last_tick: Mono,
}

impl<const N: usize> Spark<N> {
    pub fn new(now: Mono) -> Self {
        Self {
            buckets: [0; N],
            head: 0,
            last_tick: now,
        }
    }

    /// Increment the current bucket by `count`. Advances buckets if seconds have
    /// elapsed since the last `push` or `tick`.
    pub fn push(&mut self, count: u32, now: Mono) {
        self.advance(now);
        self.buckets[self.head] = self.buckets[self.head].saturating_add(count);
    }

    /// Move the ring head forward without recording activity. Use to keep the
    /// sparkline aligned with wall-clock time on idle.
    pub fn tick(&mut self, now: Mono) {
        self.advance(now);
    }

    /// Iterate buckets in chronological order (oldest → newest).
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        let start = (self.head + 1) % N;
        (0..N).map(move |i| self.buckets[(start + i) % N])
    }

    /// Largest bucket value (for autoscaling the rendered glyph).
    pub fn peak(&self) -> u32 {
        *self.buckets.iter().max().unwrap_or(&0)
    }

    fn advance(&mut self, now: Mono) {
        let elapsed = now.saturating_duration_since(self.last_tick);
        let secs = elapsed.as_secs() as usize;
        if secs == 0 {
            return;
        }
        let steps = secs.min(N);
        for _ in 0..steps {
            self.head = (self.head + 1) % N;
            self.buckets[self.head] = 0;
        }
        self.last_tick += Duration::from_secs(secs as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn push_within_same_second_accumulates() {
        let t0 = Mono::now();
        let mut s: Spark<10> = Spark::new(t0);
        s.push(2, t0);
        s.push(3, t0);
        assert_eq!(s.peak(), 5);
    }

    #[test]
    fn iter_is_oldest_first() {
        let t0 = Mono::now();
        let mut s: Spark<5> = Spark::new(t0);
        s.push(1, t0);
        s.push(2, t0 + Duration::from_secs(1));
        s.push(3, t0 + Duration::from_secs(2));
        let v: Vec<u32> = s.iter().collect();
        assert_eq!(v.last().copied(), Some(3));
    }

    #[test]
    fn rolls_over_on_full_cycle() {
        let t0 = Mono::now();
        let mut s: Spark<3> = Spark::new(t0);
        for i in 0..5 {
            s.push(1, t0 + Duration::from_secs(i));
        }
        let total: u32 = s.iter().sum();
        assert_eq!(total, 3);
    }
}
