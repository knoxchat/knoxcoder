//! Task timing when a runnable runs inside another one on the same thread.
//!
//! Upstream keeps one `running` slot per thread: `update_running_task` fills
//! it before a runnable runs and `save_task_timing` takes it afterwards,
//! expecting it to be there. That holds while runnables run one after another.
//! On Windows a runnable can block in a nested message loop (a synchronous COM
//! wait such as WebView2's `AddScriptToExecuteOnDocumentCreated`, a modal
//! dialog), and the dispatcher runs the runnables that loop delivers on the
//! same stack. The inner runnable overwrites the slot and its save takes it,
//! so the outer runnable's save finds it empty and panics with "this function
//! is only ever called after register_task_start".
//!
//! Starting a runnable now sets the occupied slot aside, and saving it puts
//! the outer runnable back, so every save takes the timing of the runnable
//! that is ending. The outer runnable's time includes the inner one's, which
//! is how long it really kept the thread.

use std::cell::RefCell;

use crate::profiler::ActiveTiming;

thread_local! {
    /// The runnables this thread's running one interrupted, innermost last.
    static INTERRUPTED: RefCell<Vec<ActiveTiming>> = const { RefCell::new(Vec::new()) };
}

/// Sets aside the runnable `running` held when another one starts on top of
/// it. Called with the slot's previous value just before it is overwritten.
pub(crate) fn interrupt(running: Option<ActiveTiming>) {
    if let Some(running) = running {
        INTERRUPTED.with_borrow_mut(|interrupted| interrupted.push(running));
    }
}

/// The runnable to put back into `running` once the current one is saved:
/// the one it interrupted, or `None` when it ran at the top of the stack.
pub(crate) fn resume() -> Option<ActiveTiming> {
    INTERRUPTED.with_borrow_mut(Vec::pop)
}

#[cfg(test)]
mod tests {
    use std::{panic::Location, thread};

    use gpui_scheduler::{Instant, SpawnTime};

    use crate::profiler::{ThreadTimings, YieldTime};

    #[test]
    fn nested_runnable_restores_the_outer_one() {
        // A fresh thread so the thread-local stack starts empty.
        thread::spawn(|| {
            let outer = Location::caller();
            let inner = Location::caller();
            let mut timings = ThreadTimings::new(None, thread::current().id());

            timings.update_running_task(SpawnTime(Instant::now()), outer, Instant::now());
            timings.update_running_task(SpawnTime(Instant::now()), inner, Instant::now());

            let inner_timing = timings.save_task_timing(YieldTime(Instant::now()));
            assert!(std::ptr::eq(inner_timing.location, inner));
            assert!(
                timings
                    .running
                    .is_some_and(|running| std::ptr::eq(running.location, outer))
            );

            let outer_timing = timings.save_task_timing(YieldTime(Instant::now()));
            assert!(std::ptr::eq(outer_timing.location, outer));
            assert!(timings.running.is_none());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn sequential_runnables_leave_nothing_behind() {
        thread::spawn(|| {
            let mut timings = ThreadTimings::new(None, thread::current().id());
            for _ in 0..3 {
                timings.update_running_task(
                    SpawnTime(Instant::now()),
                    Location::caller(),
                    Instant::now(),
                );
                timings.save_task_timing(YieldTime(Instant::now()));
                assert!(timings.running.is_none());
            }
            assert!(super::resume().is_none());
        })
        .join()
        .unwrap();
    }
}
