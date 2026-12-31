// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering as Atomic};
use std::time::Duration;
use tokio::task::yield_now;
use tokio::time::sleep;

fn seat(label: &str, rank: i64, key: &[f64]) -> WorkRequest {
    WorkRequest { key: key.into(), ..WorkRequest::new(WorkKind::Seat, rank, label) }
}

async fn take(gate: &PriorityGate, request: WorkRequest) -> Permit {
    gate.acquire(request, &CancellationToken::new()).await.unwrap()
}

#[tokio::test]
async fn permits_are_limited() {
    let gate = PriorityGate::new(2);
    let first = take(&gate, seat("a", 0, &[])).await;
    let second = take(&gate, seat("b", 0, &[])).await;
    let third = tokio::spawn({
        let gate = gate.clone();
        async move { take(&gate, seat("c", 0, &[])).await }
    });
    yield_now().await;
    assert!(!third.is_finished());
    assert_eq!(gate.stats(), GateStats { capacity: 2, in_flight: 2, waiting: 1, seats: 2, granted: 2, ..GateStats::default() });
    drop(first);
    drop(third.await.unwrap());
    drop(second);
    assert_eq!(gate.stats(), GateStats { capacity: 2, granted: 3, ..GateStats::default() });
}

/// Takes a permit in a task and says when it has it.
fn ask(gate: &PriorityGate, order: &Arc<Mutex<Vec<String>>>, request: WorkRequest) -> tokio::task::JoinHandle<()> {
    let (gate, order) = (gate.clone(), order.clone());
    tokio::spawn(async move {
        let label = request.label.clone();
        let _permit = take(&gate, request).await;
        order.lock().unwrap().push(label);
    })
}

#[tokio::test]
async fn the_rank_decides_then_the_key_then_who_came_first() {
    let gate = PriorityGate::with_limits(1, MAX_BACKGROUND, 100);
    let hold = take(&gate, seat("", 0, &[])).await;
    let order = Arc::default();
    let mut tasks = Vec::new();
    for request in
        [seat("p3", 3, &[]), seat("p1-late", 1, &[5.0]), seat("p1-early", 1, &[2.0]), seat("p1-tie-b", 1, &[2.0, 0.0]), seat("chat", RANK_INTERACTIVE, &[])]
    {
        tasks.push(ask(&gate, &order, request));
        yield_now().await;
    }
    drop(hold);
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(*order.lock().unwrap(), ["chat", "p1-early", "p1-tie-b", "p1-late", "p3"]);
}

/// Two permits for each rank: the low one is served after the fourth high one, not last.
#[tokio::test]
async fn low_ranks_are_served_too() {
    let gate = PriorityGate::with_limits(1, MAX_BACKGROUND, 2);
    let mut hold = take(&gate, seat("", 0, &[])).await;
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let low = ask(&gate, &order, seat("low", 2, &[]));
    yield_now().await;
    for number in 0..6 {
        let next = tokio::spawn({
            let gate = gate.clone();
            async move { take(&gate, seat("high", 0, &[])).await }
        });
        yield_now().await;
        drop(hold);
        hold = next.await.unwrap();
        order.lock().unwrap().push(format!("high {number}"));
    }
    drop(hold);
    low.await.unwrap();
    let order = order.lock().unwrap();
    let place = order.iter().position(|label| label == "low").unwrap();
    assert!((4..6).contains(&place), "{order:?}");
}

#[tokio::test]
async fn who_stops_waiting_leaves_the_queue() {
    let gate = PriorityGate::new(1);
    let hold = take(&gate, seat("", 0, &[])).await;
    let cancel = CancellationToken::new();
    let (stopped, ()) = tokio::join!(gate.acquire(seat("KX-1", 0, &[]), &cancel), async {
        assert_eq!(gate.stats().waiting, 1);
        cancel.cancel();
    });
    assert_eq!(stopped.err().unwrap().to_string(), "KX-1: stopped before it started");
    assert_eq!(gate.stats().waiting, 0);
    assert_eq!(gate.acquire(seat("", 0, &[]), &cancel).await.err().unwrap().to_string(), "stopped before it started");

    // A future that is dropped gives back also a permit that it had not seen yet.
    let mut waiting = Box::pin(take(&gate, seat("", 0, &[])));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(hold);
    assert_eq!(gate.stats().in_flight, 1);
    drop(waiting);
    let stats = gate.stats();
    assert_eq!((stats.in_flight, stats.waiting, stats.seats), (0, 0, 0));
}

#[tokio::test]
async fn background_runs_leave_room_for_others() {
    let gate = PriorityGate::with_limits(4, 1, AGING_GRANTS);
    let background = || WorkRequest::new(WorkKind::Background, 0, "");
    let first = take(&gate, background()).await;
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let second = ask(&gate, &order, background());
    yield_now().await;
    let permit = take(&gate, seat("", 3, &[])).await;
    let stats = gate.stats();
    assert_eq!((stats.background, stats.seats, stats.waiting), (1, 1, 1));
    drop(first);
    second.await.unwrap();
    drop(permit);
    gate.set_capacity(0);
    assert_eq!(gate.stats().capacity, 1);
    assert_eq!(PriorityGate::default().stats().capacity, MAX_CONCURRENCY);
}

#[test]
fn a_call_says_how_many_run_at_once() {
    for (asked, count) in [(Some(5.7), 5), (Some(99.0), 8), (Some(0.5), 3), (Some(f64::NAN), 3), (Some(f64::INFINITY), 3), (Some(-1.0), 3), (None, 3)] {
        assert_eq!(concurrency(asked), count, "{asked:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn bounded_work_keeps_its_order() {
    let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (running, most) = (&running, &most);
    let results = run_bounded([30, 10, 20, 5], 2, |ms| async move {
        most.fetch_max(running.fetch_add(1, Atomic::SeqCst) + 1, Atomic::SeqCst);
        sleep(Duration::from_millis(ms)).await;
        running.fetch_sub(1, Atomic::SeqCst);
        ms
    })
    .await;
    assert_eq!((results, most.load(Atomic::SeqCst)), (vec![30, 10, 20, 5], 2));
}
