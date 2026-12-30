//! Bound one foreground turn, not the PTY stream. The reader's packet boundaries matter
//! for recording, auto replies and shell integration; leave the bytes and their order intact.

use std::task::Poll;
use std::time::{Duration, Instant};

use super::PtyEvent;

const MAX_PACKETS: usize = 32;
const MAX_BYTES: usize = 64 * 1024;
const MAX_TIME: Duration = Duration::from_millis(2);

/// Requeue this foreground task once so input and drawing get a turn. A zero-duration
/// GPUI timer is immediately ready; a real timer would throttle sustained output.
pub(super) async fn yield_once() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            return Poll::Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

/// Start with the packet that woke the task, then take only already-ready packets. Checking
/// the time between packets includes parsing and host callbacks, not just queue traversal.
pub(super) fn ready<'a>(
    first: PtyEvent,
    mut receive: impl FnMut() -> Option<PtyEvent> + 'a,
    pending: &'a mut Option<PtyEvent>,
) -> impl Iterator<Item = PtyEvent> + 'a {
    let start = Instant::now();
    let mut first = Some(first);
    let mut packets = 0;
    let mut bytes = 0;
    std::iter::from_fn(move || {
        let event = first.take().or_else(&mut receive)?;
        let size = match &event {
            PtyEvent::Data(data) => data.len(),
            PtyEvent::Exit(_) => 0,
        };
        // Always make progress, including a single large read or a lone echoed key.
        if packets != 0 && (packets == MAX_PACKETS || bytes + size > MAX_BYTES || start.elapsed() >= MAX_TIME) {
            *pending = Some(event);
            return None;
        }
        packets += 1;
        bytes += size;
        Some(event)
    })
    .fuse()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn a_backlog_requeues_the_task_once_instead_of_spinning_or_sleeping() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Wake, Waker};
        struct Counter(AtomicUsize);
        impl Wake for Counter {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let counter = Arc::new(Counter(AtomicUsize::new(0)));
        let waker = Waker::from(counter.clone());
        let mut cx = Context::from_waker(&waker);
        let mut step = std::pin::pin!(yield_once());
        assert!(step.as_mut().poll(&mut cx).is_pending());
        assert!(step.as_mut().poll(&mut cx).is_ready());
        assert_eq!(counter.0.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn one_echo_is_delivered_before_looking_for_more() {
        let mut pending = None;
        let mut batch = ready(PtyEvent::Data(vec![b'x']), || panic!("waited before dispatching the echo"), &mut pending);
        assert!(matches!(batch.next(), Some(PtyEvent::Data(data)) if data == b"x"));
    }

    #[test]
    fn a_continuously_ready_reader_cannot_monopolize_the_foreground() {
        let mut pending = None;
        let count = ready(PtyEvent::Data(vec![0]), || Some(PtyEvent::Data(vec![1])), &mut pending).count();
        assert!((1..=MAX_PACKETS).contains(&count));
        assert!(matches!(pending, Some(PtyEvent::Data(data)) if data == [1]));
    }

    #[test]
    fn a_full_read_is_not_split_or_discarded_when_it_crosses_the_byte_limit() {
        let mut pending = None;
        let mut stream = VecDeque::from([PtyEvent::Data(vec![1; MAX_BYTES]), PtyEvent::Exit(Some(7))]);
        let count = ready(PtyEvent::Data(vec![0]), || stream.pop_front(), &mut pending).count();
        assert_eq!(count, 1);
        assert!(matches!(pending, Some(PtyEvent::Data(ref data)) if data.len() == MAX_BYTES));
        assert!(matches!(stream.pop_front(), Some(PtyEvent::Exit(Some(7)))));
    }

    #[test]
    fn bursts_preserve_split_utf8_and_control_sequences_then_exit() {
        let text = "\x1b]633;A\x07Привет\x1b[31m!\x1b[0m\r\n".repeat(12);
        let mut stream: VecDeque<_> = text.bytes().map(|b| PtyEvent::Data(vec![b])).collect();
        stream.push_back(PtyEvent::Exit(Some(42)));
        let mut pending = None;
        let mut data = Vec::new();
        let mut turns = 0;
        let mut exited = false;
        while let Some(first) = pending.take().or_else(|| stream.pop_front()) {
            turns += 1;
            for event in ready(first, || stream.pop_front(), &mut pending) {
                assert!(!exited);
                match event {
                    PtyEvent::Data(bytes) => data.extend(bytes),
                    PtyEvent::Exit(code) => {
                        assert_eq!(code, Some(42));
                        exited = true;
                    }
                }
            }
        }
        assert!(exited && turns > 1);
        assert_eq!(data, text.as_bytes());
    }
}
