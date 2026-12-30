//! textModelTokens.ts `RangePriorityQueueImpl`: the sorted, disjoint line ranges whose end state is not trusted.

use std::ops::Range;

#[derive(Default)]
pub struct InvalidLines {
    ranges: Vec<Range<usize>>,
}

impl InvalidLines {
    pub fn min(&self) -> Option<usize> {
        self.ranges.first().map(|range| range.start)
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn contains(&self, value: usize) -> bool {
        let index = self.ranges.partition_point(|range| range.end <= value);
        self.ranges.get(index).is_some_and(|range| range.start <= value)
    }

    pub fn delete(&mut self, value: usize) {
        let Some(index) = self.ranges.iter().position(|range| range.contains(&value)) else { return };
        let range = self.ranges[index].clone();
        match (range.start == value, range.end == value + 1) {
            (true, true) => {
                self.ranges.remove(index);
            }
            (true, false) => self.ranges[index] = value + 1..range.end,
            (false, true) => self.ranges[index] = range.start..value,
            (false, false) => {
                self.ranges.splice(index..=index, [range.start..value, value + 1..range.end]);
            }
        }
    }

    /// `OffsetRange.addRange`: ranges that overlap or touch `range` merge with it.
    pub fn add_range(&mut self, range: Range<usize>) {
        let first = self.ranges.iter().take_while(|existing| existing.end < range.start).count();
        let after = first + self.ranges[first..].iter().take_while(|existing| existing.start <= range.end).count();
        if first == after {
            self.ranges.insert(first, range);
            return;
        }
        let merged = range.start.min(self.ranges[first].start)..range.end.max(self.ranges[after - 1].end);
        self.ranges.splice(first..after, [merged]);
    }

    /// `addRangeAndResize`: `range` becomes `new_length` long, shifting the ranges after it, and is added.
    pub fn add_range_and_resize(&mut self, range: Range<usize>, new_length: usize) {
        let first = self.ranges.iter().take_while(|existing| range.start > existing.end).count();
        let after = first + self.ranges[first..].iter().take_while(|existing| range.end >= existing.start).count();
        let shift = |value: usize| value + new_length - range.len();
        for existing in &mut self.ranges[after..] {
            *existing = shift(existing.start)..shift(existing.end);
        }
        if first == after {
            if new_length > 0 {
                self.ranges.insert(first, range.start..range.start + new_length);
            }
            return;
        }
        let merged = range.start.min(self.ranges[first].start)..shift(range.end.max(self.ranges[after - 1].end));
        if merged.is_empty() {
            self.ranges.drain(first..after);
        } else {
            self.ranges.splice(first..after, [merged]);
        }
    }

    #[cfg(test)]
    fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// textModelTokens.test.ts "addRange", without its negative offsets: lines start at 0.
    #[test]
    fn add_range() {
        let mut queue = InvalidLines::default();
        queue.add_range(0..2);
        queue.add_range(10..13);
        queue.add_range(20..24);
        assert_eq!(queue.ranges(), [0..2, 10..13, 20..24]);
        queue.add_range(2..10);
        assert_eq!(queue.ranges(), [0..13, 20..24]);
        queue.add_range(14..19);
        assert_eq!(queue.ranges(), [0..13, 14..19, 20..24]);
        queue.add_range(10..22);
        assert_eq!(queue.ranges(), [0..24]);
    }

    /// textModelTokens.test.ts "addRangeAndResize".
    #[test]
    fn add_range_and_resize() {
        let mut queue = InvalidLines::default();
        queue.add_range(0..20);
        queue.add_range(100..120);
        queue.add_range(200..220);
        queue.add_range_and_resize(25..27, 0);
        assert_eq!(queue.ranges(), [0..20, 98..118, 198..218]);
        queue.add_range_and_resize(19..20, 0);
        assert_eq!(queue.ranges(), [0..19, 97..117, 197..217]);
        queue.add_range_and_resize(19..97, 0);
        assert_eq!(queue.ranges(), [0..39, 119..139]);
        queue.add_range_and_resize(0..1000, 0);
        assert!(queue.ranges().is_empty());
    }

    #[test]
    fn delete_splits_a_range() {
        let mut queue = InvalidLines::default();
        queue.add_range(0..5);
        queue.delete(0);
        queue.delete(2);
        queue.delete(4);
        assert_eq!(queue.ranges(), [1..2, 3..4]);
        assert_eq!(queue.min(), Some(1));
    }
}
