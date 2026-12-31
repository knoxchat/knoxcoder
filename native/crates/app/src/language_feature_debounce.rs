//! languageFeatureDebounce.ts `FeatureDebounceInformation`: a feature's delay before it asks its providers again,
//! learned from how long they took to answer for the model.
//! The product build's service: every feature starts from `min * 1.5`, as each is created before any request
//! answered (the service's `_overallAverage` is still 0 then).

use std::time::Duration;

/// `new LRUCache(50, 0.7)`: past 50 entries it keeps the newest `Math.round(50 * 0.7)`.
const LRU_LIMIT: usize = 50;
const LRU_TRIMMED: usize = 35;
const WINDOW: usize = 6;

/// `languageFeatureDebounceService.for(registry, name, { min: MIN, max: MAX })`, in milliseconds; upstream's `max`
/// defaults to `min ** 2`.
#[derive(Default)]
pub struct FeatureDebounce<const MIN: u64, const MAX: u64> {
    /// Least recent first.
    cache: Vec<(String, SlidingWindowAverage)>,
}

impl<const MIN: u64, const MAX: u64> FeatureDebounce<MIN, MAX> {
    const MIN: f64 = MIN as f64;
    const MAX: f64 = MAX as f64;

    /// `get`: the clamped average of `key`'s last answer times, else `default`. `key` is the model's id with its
    /// providers'.
    pub fn get(&mut self, key: &str) -> Duration {
        let value = match self.cache.iter().position(|(stored, _)| stored == key) {
            Some(index) => {
                let entry = self.cache.remove(index);
                let value = entry.1.value;
                self.cache.push(entry);
                value.clamp(Self::MIN, Self::MAX)
            }
            None => self.default_delay(),
        };
        // setTimeout takes the delay as a whole number of milliseconds.
        Duration::from_millis(value as u64)
    }

    /// `update`: records an answer time of `key`.
    pub fn update(&mut self, key: &str, elapsed: Duration) {
        let mut average = match self.cache.iter().position(|(stored, _)| stored == key) {
            Some(index) => self.cache.remove(index).1,
            None => SlidingWindowAverage::default(),
        };
        average.update(elapsed.as_secs_f64() * 1000.);
        self.cache.push((key.to_owned(), average));
        if self.cache.len() > LRU_LIMIT {
            self.cache.drain(..self.cache.len() - LRU_TRIMMED);
        }
    }

    /// `default`: the moving average of every key's average, truncated, or `min * 1.5` while it is 0.
    fn default_delay(&self) -> f64 {
        let mut overall = 0.;
        for (n, (_, average)) in self.cache.iter().enumerate() {
            overall += (average.value - overall) / (n + 1) as f64;
        }
        let value = match overall.trunc() {
            0. => Self::MIN * 1.5,
            truncated => truncated,
        };
        value.clamp(Self::MIN, Self::MAX)
    }
}

/// numbers.ts `SlidingWindowAverage(6)`.
#[derive(Default)]
struct SlidingWindowAverage {
    values: [f64; WINDOW],
    index: usize,
    n: usize,
    sum: f64,
    value: f64,
}

impl SlidingWindowAverage {
    fn update(&mut self, value: f64) {
        self.sum += value - self.values[self.index];
        self.values[self.index] = value;
        self.index = (self.index + 1) % WINDOW;
        self.n = (self.n + 1).min(WINDOW);
        self.value = self.sum / self.n as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn the_delay_starts_at_one_and_a_half_min_then_follows_the_last_six_answers() {
        let mut debounce = FeatureDebounce::<50, 200>::default();
        assert_eq!(debounce.get("a"), ms(75));
        debounce.update("a", ms(120));
        assert_eq!(debounce.get("a"), ms(120));
        for _ in 0..6 {
            debounce.update("a", ms(90));
        }
        assert_eq!(debounce.get("a"), ms(90));
        debounce.update("a", ms(10));
        assert_eq!(debounce.get("a"), ms(76));
        for _ in 0..6 {
            debounce.update("a", ms(10));
        }
        assert_eq!(debounce.get("a"), ms(50));
        debounce.update("a", ms(10_000));
        assert_eq!(debounce.get("a"), ms(200));
    }

    #[test]
    fn a_new_key_starts_from_the_average_of_the_others() {
        let mut debounce = FeatureDebounce::<25, 625>::default();
        debounce.update("a", ms(100));
        debounce.update("b", ms(301));
        assert_eq!(debounce.get("c"), ms(200));
        assert_eq!(debounce.get("d"), ms(200));
    }

    #[test]
    fn past_fifty_keys_the_oldest_go() {
        let mut debounce = FeatureDebounce::<50, 2500>::default();
        for key in 0..51 {
            debounce.update(&key.to_string(), ms(100));
        }
        assert_eq!(debounce.cache.len(), 35);
        assert_eq!(debounce.cache[0].0, "16");
    }
}
