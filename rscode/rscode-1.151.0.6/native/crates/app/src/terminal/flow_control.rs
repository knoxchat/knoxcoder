//! VS Code's terminalProcess.ts flow control, measured in the bytes carried by our PTY packets.
//! The thresholds match FlowControlConstants in src/vs/platform/terminal/common/terminal.ts.

use std::io;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;

use super::pty::PtyEvent;

pub const HIGH_WATERMARK: usize = 100_000;
pub const LOW_WATERMARK: usize = 5_000;

// A child can request replies forever without reading stdin. Count even tiny packets
// against the budget, including the packet currently waiting on the OS.
const REPLY_BUDGET: usize = 4 * 1024 * 1024;

pub(super) enum Input {
    User,
    Reply,
}

#[derive(Default)]
struct State {
    unacked: usize,
    paused: bool,
    resumes: u64,
    closed: bool,
    input: Option<mpsc::Sender<(Vec<u8>, usize)>>,
    replies: usize,
    #[cfg(unix)]
    cancel: Option<std::io::PipeWriter>,
}

#[derive(Default)]
pub struct FlowControl {
    state: Mutex<State>,
    changed: Condvar,
}

impl FlowControl {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Closing the only writer wakes every poll on this session, even if the child ignores HUP.
    #[cfg(unix)]
    pub(super) fn cancellation_pipe(&self) -> std::io::Result<std::io::PipeReader> {
        let (stop, cancel) = std::io::pipe()?;
        self.state.lock().unwrap().cancel = Some(cancel);
        Ok(stop)
    }

    /// One FIFO per launch, independent of the output watermarks. Never hold the
    /// session lock across a write, which may need the pump to acknowledge more output.
    pub(super) fn start_writer(self: &Arc<Self>, mut write: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static) -> io::Result<()> {
        let (sender, receiver) = mpsc::channel();
        self.state.lock().unwrap().input = Some(sender);
        let flow = self.clone();
        std::thread::Builder::new().name("pty-write".into()).spawn(move || {
            for (bytes, cost) in receiver {
                if flow.state.lock().unwrap().closed {
                    break;
                }
                if write(&bytes).is_err() {
                    break;
                }
                if cost != 0 {
                    flow.state.lock().unwrap().replies -= cost;
                }
            }
        })?;
        Ok(())
    }

    pub(super) fn write(&self, bytes: Vec<u8>, source: Input) -> bool {
        let cost = match source {
            Input::User => 0,
            Input::Reply => bytes.len().max(64),
        };
        let mut state = self.state.lock().unwrap();
        if cost <= REPLY_BUDGET - state.replies
            && let Some(input) = &state.input
            && input.send((bytes, cost)).is_ok()
        {
            state.replies += cost;
            true
        } else {
            false
        }
    }

    /// Count and enqueue under the same lock that seals the stream before Exit. Only the reader waits.
    pub fn send(&self, events: &UnboundedSender<PtyEvent>, bytes: &[u8]) -> bool {
        let packet = bytes.to_vec();
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return false;
        }
        state.unacked += packet.len();
        if events.unbounded_send(PtyEvent::Data(packet)).is_err() {
            return false;
        }
        if state.unacked > HIGH_WATERMARK {
            state.paused = true;
            state = self.changed.wait_while(state, |s| !s.closed && s.unacked >= LOW_WATERMARK).unwrap();
            state.paused = false;
            state.resumes += 1;
            self.changed.notify_all();
        }
        !state.closed
    }

    pub fn ack(&self, bytes: usize) {
        let mut state = self.state.lock().unwrap();
        state.unacked = state.unacked.saturating_sub(bytes);
        if state.paused && state.unacked < LOW_WATERMARK {
            self.changed.notify_all();
        }
    }

    /// Give a reader paused across child exit a full flush interval after it actually resumes. A
    /// descendant can keep the PTY open and even keep writing, so grant this extension only once.
    pub fn drain(&self, grace: Duration) {
        let state = self.state.lock().unwrap();
        let resumes = state.resumes;
        let (mut state, _) = self.changed.wait_timeout_while(state, grace, |s| !s.closed && s.resumes == resumes).unwrap();
        if state.paused && state.resumes == resumes {
            state = self.changed.wait_while(state, |s| !s.closed && s.resumes == resumes).unwrap();
        }
        if state.resumes != resumes {
            (state, _) = self.changed.wait_timeout_while(state, grace, |s| !s.closed).unwrap();
        }
        self.close_locked(&mut state);
    }

    /// EOF, cancellation of the pump, and disposal of the PTY all release both waiters.
    pub fn close(&self) {
        self.close_locked(&mut self.state.lock().unwrap());
    }

    fn close_locked(&self, state: &mut State) {
        state.closed = true;
        state.input = None;
        #[cfg(unix)]
        drop(state.cancel.take());
        self.changed.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn unacked(&self) -> usize {
        self.state.lock().unwrap().unacked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::channel::mpsc::unbounded;
    use std::sync::mpsc::{self, RecvTimeoutError, channel};
    use std::thread;
    use std::time::Instant;

    const WAIT: Duration = Duration::from_millis(50);
    const TIMEOUT: Duration = Duration::from_secs(2);

    #[cfg(unix)]
    impl crate::terminal::TerminalInstance {
        /// Hold the writer's queue without draining it, one packet short of the reply budget.
        pub(crate) fn stall_pty_writer(&self) -> mpsc::Receiver<(Vec<u8>, usize)> {
            let flow = &self.pty.as_ref().unwrap().flow;
            let (sender, receiver) = channel();
            flow.state.lock().unwrap().input = Some(sender);
            flow.write(vec![0; REPLY_BUDGET - 64], Input::Reply);
            receiver.recv().unwrap();
            receiver
        }
    }

    fn paused_reader(flow: &Arc<FlowControl>) -> mpsc::Receiver<bool> {
        let (sender, _receiver) = unbounded();
        let (result, resumed) = channel();
        let reader = flow.clone();
        thread::spawn(move || {
            let _ = result.send(reader.send(&sender, &vec![0; HIGH_WATERMARK + 1]));
        });
        let deadline = Instant::now() + TIMEOUT;
        while !flow.state.lock().unwrap().paused {
            assert!(Instant::now() < deadline, "the reader never paused");
            thread::yield_now();
        }
        resumed
    }

    #[test]
    fn replies_have_a_budget_even_during_a_blocked_write_and_leave_room_for_keys() {
        let flow = FlowControl::new();
        let (sent, received) = channel();
        let (resume, blocked) = channel();
        flow.start_writer(move |bytes| {
            sent.send((bytes[0], bytes.len())).unwrap();
            if bytes[0] == b'a' {
                blocked.recv_timeout(TIMEOUT).unwrap();
            }
            Ok(())
        }).unwrap();
        flow.write(vec![b'a'; REPLY_BUDGET], Input::Reply);
        assert_eq!(received.recv_timeout(TIMEOUT).unwrap(), (b'a', REPLY_BUDGET));
        flow.write(vec![b'b'], Input::Reply);
        flow.write(vec![3], Input::User);
        resume.send(()).unwrap();
        assert_eq!(received.recv_timeout(TIMEOUT).unwrap(), (3, 1));
        flow.write(vec![b'c'], Input::Reply);
        assert_eq!(received.recv_timeout(TIMEOUT).unwrap(), (b'c', 1));
        flow.close();
        assert_eq!(received.recv_timeout(TIMEOUT), Err(RecvTimeoutError::Disconnected));
    }

    #[test]
    fn only_a_count_strictly_over_high_pauses_and_only_below_low_resumes() {
        let flow = FlowControl::new();
        let (sender, _receiver) = unbounded();
        assert!(flow.send(&sender, &vec![0; HIGH_WATERMARK]));
        flow.ack(usize::MAX);
        assert_eq!(flow.unacked(), 0);
        let resumed = paused_reader(&flow);
        flow.ack(HIGH_WATERMARK - LOW_WATERMARK + 1);
        flow.changed.notify_all();
        assert_eq!(resumed.recv_timeout(WAIT), Err(RecvTimeoutError::Timeout));
        flow.ack(1);
        assert_eq!(resumed.recv_timeout(TIMEOUT), Ok(true));
    }

    #[test]
    fn close_wakes_a_paused_reader_and_returns_false() {
        let flow = FlowControl::new();
        let resumed = paused_reader(&flow);
        flow.close();
        assert_eq!(resumed.recv_timeout(TIMEOUT), Ok(false));
    }

    #[test]
    fn exit_allows_a_final_read_after_resume_even_if_the_original_flush_interval_expired() {
        let flow = FlowControl::new();
        let resumed = paused_reader(&flow);
        let (sender, mut receiver) = unbounded();
        let tail = sender.clone();
        let waiter = flow.clone();
        let finish = thread::spawn(move || {
            waiter.drain(WAIT);
            sender.unbounded_send(PtyEvent::Exit(Some(7))).unwrap();
        });
        thread::sleep(WAIT * 2);
        flow.ack(HIGH_WATERMARK);
        assert_eq!(resumed.recv_timeout(TIMEOUT), Ok(true));
        assert!(flow.send(&tail, b"tail"));
        flow.close();
        finish.join().unwrap();
        assert!(matches!(receiver.try_recv(), Ok(PtyEvent::Data(data)) if data == b"tail"));
        assert!(matches!(receiver.try_recv(), Ok(PtyEvent::Exit(Some(7)))));
    }

    #[test]
    fn an_inherited_pty_cannot_keep_extending_the_exit_timeout() {
        let flow = FlowControl::new();
        let resumed = paused_reader(&flow);
        let waiter = flow.clone();
        let (done, finished) = channel();
        thread::spawn(move || {
            waiter.drain(WAIT);
            done.send(()).unwrap();
        });
        thread::sleep(WAIT * 2);
        flow.ack(HIGH_WATERMARK + 1);
        assert_eq!(resumed.recv_timeout(TIMEOUT), Ok(true));
        let inherited = paused_reader(&flow);
        finished.recv_timeout(TIMEOUT).expect("exit while a descendant holds the PTY");
        assert_eq!(inherited.recv_timeout(TIMEOUT), Ok(false));
    }
}
