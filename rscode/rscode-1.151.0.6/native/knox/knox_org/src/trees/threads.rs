// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Work on many files at once (`treeWorkers.ts`, ORG-192): one file costs a handful of system calls, and a repository has thousands.

use anyhow::Result;
use std::panic;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

/// How many items a thread takes at a time.
const CHUNK: usize = 16;

fn count() -> usize {
    thread::available_parallelism().map_or(2, usize::from).clamp(2, 6)
}

/// The results in the order of `items`. Stops at an error, and gives the first one.
pub fn try_map<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> Result<R> + Sync) -> Result<Vec<R>> {
    if items.len() <= CHUNK {
        return items.iter().map(work).collect();
    }
    let (next, has_failed) = (AtomicUsize::new(0), AtomicBool::new(false));
    let run = || {
        let mut done: Vec<(usize, Result<R>)> = Vec::new();
        while !has_failed.load(Ordering::Relaxed) {
            let start = next.fetch_add(CHUNK, Ordering::Relaxed);
            let Some(chunk) = items.get(start..items.len().min(start + CHUNK)).filter(|chunk| !chunk.is_empty()) else { break };
            for (at, item) in chunk.iter().enumerate() {
                let result = work(item);
                let is_error = result.is_err();
                done.push((start + at, result));
                if is_error {
                    has_failed.store(true, Ordering::Relaxed);
                    return done;
                }
            }
        }
        done
    };
    let mut results: Vec<(usize, Result<R>)> = thread::scope(|scope| {
        let threads: Vec<_> = (0..count().min(items.len().div_ceil(CHUNK))).map(|_| scope.spawn(run)).collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap_or_else(|panic| panic::resume_unwind(panic))).collect()
    });
    results.sort_unstable_by_key(|(at, _)| *at);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    #[test]
    fn results_keep_their_order_and_an_error_ends_the_work() {
        let items: Vec<usize> = (0..1_000).collect();
        assert_eq!(try_map(&items, |n| Ok(n * 2)).unwrap(), items.iter().map(|n| n * 2).collect::<Vec<_>>());
        assert_eq!(try_map(&[] as &[u8], |n| Ok(*n)).unwrap(), b"");
        for count in [3, 1_000] {
            let failed = try_map(&items[..count], |n| if *n == 2 { bail!("item {n}") } else { Ok(()) });
            assert_eq!(failed.unwrap_err().to_string(), "item 2");
        }
    }
}
