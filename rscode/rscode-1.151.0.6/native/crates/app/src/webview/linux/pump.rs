//! GTK's event pump on GPUI's loop (`pump_gtk`): GTK's events run as soon as one of GLib's poll fds is ready
//! (`Doorbell`: WebKit's IPC that brings a painted frame), a GLib timeout is due, or GPUI hands GTK something
//! (`nudge_pump`); at least every `pump_interval`. Before, the pump ran GTK every 8 ms whatever happened: 125 wakeups a
//! second on the main thread and the timer thread with every webview idle.

use std::cell::OnceCell;
use std::time::Duration;

use gpui::BackgroundExecutor;
use gtk::glib;
use gtk::glib::translate::ToGlibPtr;

thread_local! {
    /// Wakes the pump (`nudge_pump`), once its doorbell exists.
    static PUMP_NUDGE: OnceCell<futures::channel::mpsc::UnboundedSender<()>> = const { OnceCell::new() };
}

/// The pump's state between two runs of GTK's events: its doorbell, once made, and how long it waits next.
pub(super) struct Pump {
    doorbell: Option<Doorbell>,
    initialized: bool,
    /// How often GTK runs without a doorbell.
    interval: Duration,
    /// The last wait ended before its time (a ring, a nudge, a source ready).
    early: bool,
    wait: Duration,
    /// The doorbell polls GLib's fds for this wait.
    armed: bool,
}

impl Pump {
    /// A pump that runs GTK every `interval` until it has a doorbell.
    pub(super) fn new(interval: Duration) -> Self {
        Pump { doorbell: None, initialized: false, interval, early: false, wait: interval, armed: false }
    }

    /// After GTK's events ran (`dispatched` when GLib dispatched any): sets the next wait from GLib's fds and timeout
    /// and arms the doorbell with those fds, making the doorbell the first time.
    pub(super) fn ran(&mut self, context: &glib::MainContext, dispatched: bool) {
        if !self.initialized {
            self.initialized = true;
            self.doorbell = Doorbell::new().inspect_err(|error| eprintln!("[webview] GTK runs every {:?}, without a doorbell: {error}", self.interval)).ok();
            if let Some(doorbell) = &self.doorbell {
                PUMP_NUDGE.with(|nudge| nudge.set(doorbell.ring.clone()).ok());
            }
        }
        match self.doorbell.as_mut() {
            // An early run in which GLib dispatched nothing (an fd it keeps ready without a source to take it) waits for
            // the interval once, so such an fd cannot spin the pump.
            Some(doorbell) if !self.early || dispatched => {
                doorbell.drain();
                if let Some(poll) = glib_poll(context) {
                    if poll.ready {
                        self.wait = Duration::ZERO;
                    } else {
                        self.wait = poll.timeout.map_or(self.wait, |timeout| timeout.min(self.wait));
                        doorbell.arm(poll.fds);
                    }
                }
                self.armed = true;
            }
            Some(doorbell) => {
                doorbell.drain();
                self.wait = self.interval;
            }
            None => self.wait = self.interval,
        }
    }

    /// Waits until GTK's events should run again: the wait `ran` set, cut short by the doorbell when it is armed.
    pub(super) async fn wait(&mut self, executor: &BackgroundExecutor) {
        self.early = self.wait.is_zero();
        let timer = executor.timer(self.wait);
        let armed = std::mem::take(&mut self.armed);
        let rang = match self.doorbell.as_mut().filter(|_| armed) {
            Some(doorbell) => matches!(futures::future::select(futures::StreamExt::next(&mut doorbell.rings), timer).await, futures::future::Either::Left(_)),
            None => {
                timer.await;
                false
            }
        };
        self.early |= rang;
        self.wait = pump_interval(self.doorbell.is_some(), self.interval);
    }
}

/// Wakes `pump_gtk` now: GPUI handed GTK something (an event, a size, a script) whose sources GLib attached on this
/// thread, which rings no doorbell.
pub(super) fn nudge_pump() {
    PUMP_NUDGE.with(|nudge| {
        if let Some(nudge) = nudge.get() {
            let _ = nudge.unbounded_send(());
        }
    });
}

/// How long the pump waits at most: `IDLE_PUMP_INTERVAL` with a doorbell, whether or not GTK is busy, as GLib's fds
/// and timeouts and every GTK call from GPUI wake it on time; `interval` without one. The 8 ms interval also ran
/// while GTK had dispatched anything in the last half second, so a page that kept painting (a spinner) woke the main
/// thread 125 times a second on top of its frames, for sources that already ring or nudge.
fn pump_interval(doorbell: bool, interval: Duration) -> Duration {
    if doorbell { IDLE_PUMP_INTERVAL } else { interval }
}

/// The longest the pump waits with a doorbell: a bound for a source GLib attaches on this thread outside the pump (a
/// GTK call not behind `nudge_pump`), which rings no doorbell. Input and every other GTK call from GPUI nudge it, and
/// GLib's own fds and timeouts wake it on time.
const IDLE_PUMP_INTERVAL: Duration = Duration::from_millis(50);

/// GLib's poll fds and timeout for the pump's next wait, from the default context's prepare, query and check
/// (`g_main_context_iterate` runs the same around its poll); `ready` when a source is ready already.
struct GlibPoll {
    fds: Vec<libc::pollfd>,
    timeout: Option<Duration>,
    ready: bool,
}

fn glib_poll(context: &glib::MainContext) -> Option<GlibPoll> {
    let _owner = context.acquire().ok()?;
    let raw: *mut glib::ffi::GMainContext = context.to_glib_none().0;
    let mut priority = 0;
    // SAFETY: `raw` is the default context, which this thread owns (`acquire` above) while the guard lives; `priority`
    // is a live out-parameter.
    let ready = unsafe { glib::ffi::g_main_context_prepare(raw, &mut priority) } != glib::ffi::GFALSE;
    let mut timeout = -1;
    let mut fds = vec![glib::ffi::GPollFD { fd: 0, events: 0, revents: 0 }; 16];
    loop {
        // SAFETY: as above; `fds` holds `fds.len()` entries GLib writes at most that many of, and returns how many it
        // has, more than that when they did not fit.
        let count = unsafe { glib::ffi::g_main_context_query(raw, priority, &mut timeout, fds.as_mut_ptr(), fds.len() as i32) }.max(0) as usize;
        if count <= fds.len() {
            fds.truncate(count);
            break;
        }
        fds.resize(count, glib::ffi::GPollFD { fd: 0, events: 0, revents: 0 });
    }
    // Every prepare needs its check: GDK's Wayland source announces a read of the display in prepare
    // (`wl_display_prepare_read`) and withdraws it in check. Left announced, the next roundtrip on this thread (EGL's, as
    // the first webview probes for GL) waits for that read forever. No fd has `revents` yet, so check reads nothing.
    // SAFETY: as above; `fds` holds the `fds.len()` entries GLib just wrote.
    let ready = unsafe { glib::ffi::g_main_context_check(raw, priority, fds.as_mut_ptr(), fds.len() as i32) } != glib::ffi::GFALSE || ready;
    // GLib's G_IO_* condition bits are poll(2)'s on Linux.
    let fds = fds.iter().map(|fd| libc::pollfd { fd: fd.fd, events: fd.events as libc::c_short, revents: 0 }).collect();
    Some(GlibPoll { fds, timeout: u64::try_from(timeout).ok().map(Duration::from_millis), ready })
}

/// Rings when one of the fds it was last armed with is ready, so the pump runs GTK's events as they arrive instead of at
/// its next interval. A thread polls the armed set and rings once per arm; each arm replaces the set.
struct Doorbell {
    /// What the thread rings; `nudge_pump` rings it too.
    ring: futures::channel::mpsc::UnboundedSender<()>,
    /// `None` once dropped, which tells the thread to leave.
    sets: Option<std::sync::mpsc::Sender<Vec<libc::pollfd>>>,
    /// An eventfd that makes the thread take the newest set.
    control: std::os::fd::OwnedFd,
    rings: futures::channel::mpsc::UnboundedReceiver<()>,
}

impl Doorbell {
    fn new() -> std::io::Result<Self> {
        use std::os::fd::FromRawFd;
        // SAFETY: eventfd takes no pointers; a negative result is an error, read below.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `fd` is a new descriptor nothing else owns.
        let control = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        let (sets, armed) = std::sync::mpsc::channel();
        let (ring, rings) = futures::channel::mpsc::unbounded();
        let thread_control = control.try_clone()?;
        let thread_ring = ring.clone();
        std::thread::Builder::new().name("gtk-doorbell".into()).spawn(move || ring_when_ready(&armed, &thread_control, &thread_ring))?;
        Ok(Self { ring, sets: Some(sets), control, rings })
    }

    /// Forgets the rings that came while the pump ran: it has run since.
    fn drain(&mut self) {
        while self.rings.try_recv().is_ok() {}
    }

    /// Has the thread poll `fds` in place of its set.
    fn arm(&mut self, fds: Vec<libc::pollfd>) {
        if self.sets.as_ref().is_some_and(|sets| sets.send(fds).is_ok()) {
            signal_eventfd(&self.control);
        }
    }
}

impl Drop for Doorbell {
    fn drop(&mut self) {
        // The thread leaves when the channel is gone and it next looks: wake it from its poll.
        self.sets = None;
        signal_eventfd(&self.control);
    }
}

fn signal_eventfd(fd: &std::os::fd::OwnedFd) {
    use std::os::fd::AsRawFd;
    let one = 1u64.to_ne_bytes();
    // SAFETY: `one` is 8 live bytes, an eventfd's write unit; a full counter (EAGAIN) is still a signal.
    unsafe { libc::write(fd.as_raw_fd(), one.as_ptr().cast(), one.len()) };
}

/// The doorbell's thread: polls the newest armed set and the control eventfd; rings once when a polled fd is ready, then
/// waits for the next arm.
fn ring_when_ready(armed: &std::sync::mpsc::Receiver<Vec<libc::pollfd>>, control: &std::os::fd::OwnedFd, ring: &futures::channel::mpsc::UnboundedSender<()>) {
    use std::os::fd::AsRawFd;
    let Ok(mut fds) = armed.recv() else { return };
    loop {
        let mut polled = fds.clone();
        polled.push(libc::pollfd { fd: control.as_raw_fd(), events: libc::POLLIN, revents: 0 });
        // SAFETY: `polled` is a live array of `polled.len()` pollfd entries.
        if unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, -1) } < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        let (set, own) = polled.split_at(fds.len());
        if own[0].revents != 0 {
            let mut count = [0u8; 8];
            // SAFETY: `count` is 8 live bytes, an eventfd's read unit; the fd is non-blocking.
            unsafe { libc::read(control.as_raw_fd(), count.as_mut_ptr().cast(), count.len()) };
            match newest(armed, None) {
                Some(Some(newer)) => {
                    fds = newer;
                    continue;
                }
                Some(None) => {}
                None => return,
            }
        }
        if set.iter().any(|fd| fd.revents != 0) {
            if ring.unbounded_send(()).is_err() {
                return;
            }
            let Ok(next) = armed.recv() else { return };
            match newest(armed, Some(next)) {
                Some(Some(newer)) => fds = newer,
                _ => return,
            }
        }
    }
}

/// The newest set waiting in `armed`, from `first` on: `Some(None)` when none is, `None` when the pump is gone.
fn newest(armed: &std::sync::mpsc::Receiver<Vec<libc::pollfd>>, mut first: Option<Vec<libc::pollfd>>) -> Option<Option<Vec<libc::pollfd>>> {
    loop {
        match armed.try_recv() {
            Ok(set) => first = Some(set),
            Err(std::sync::mpsc::TryRecvError::Empty) => return Some(first),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use gtk::glib;
    use gtk::glib::translate::ToGlibPtr;

    use super::{Doorbell, IDLE_PUMP_INTERVAL};

    /// A pipe whose read end the doorbell polls, and its write end.
    fn pipe() -> (std::os::fd::OwnedFd, std::os::fd::OwnedFd) {
        use std::os::fd::FromRawFd;
        let mut fds = [0; 2];
        // SAFETY: `fds` is room for the two descriptors pipe(2) writes.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: both descriptors are new and owned by nothing else.
        unsafe { (std::os::fd::OwnedFd::from_raw_fd(fds[0]), std::os::fd::OwnedFd::from_raw_fd(fds[1])) }
    }

    fn readable(fd: &std::os::fd::OwnedFd) -> Vec<libc::pollfd> {
        use std::os::fd::AsRawFd;
        vec![libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 }]
    }

    fn write_byte(fd: &std::os::fd::OwnedFd) {
        use std::os::fd::AsRawFd;
        // SAFETY: one live byte.
        assert_eq!(unsafe { libc::write(fd.as_raw_fd(), [1u8].as_ptr().cast(), 1) }, 1);
    }

    /// Whether the doorbell rings within `within`.
    fn rings(doorbell: &mut Doorbell, within: std::time::Duration) -> bool {
        let until = std::time::Instant::now() + within;
        while std::time::Instant::now() < until {
            if doorbell.rings.try_recv().is_ok() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        false
    }

    #[test]
    fn the_pump_with_a_doorbell_waits_the_long_interval_even_while_gtk_is_busy() {
        let interval = std::time::Duration::from_millis(8);
        assert_eq!(super::pump_interval(true, interval), IDLE_PUMP_INTERVAL);
        assert_eq!(super::pump_interval(false, interval), interval);
    }

    /// A GLib source that counts its prepares not yet followed by a check, as GDK's Wayland source holds its announced
    /// read of the display between the two.
    #[repr(C)]
    struct Announcing {
        source: glib::ffi::GSource,
        announced: i32,
        prepared: i32,
    }

    unsafe extern "C" fn announce(source: *mut glib::ffi::GSource, timeout: *mut i32) -> glib::ffi::gboolean {
        // SAFETY: GLib passes the `Announcing` made below and a live out-parameter.
        unsafe {
            *timeout = -1;
            (*source.cast::<Announcing>()).announced += 1;
            (*source.cast::<Announcing>()).prepared += 1;
        }
        glib::ffi::GFALSE
    }

    unsafe extern "C" fn withdraw(source: *mut glib::ffi::GSource) -> glib::ffi::gboolean {
        // SAFETY: as in `announce`.
        unsafe { (*source.cast::<Announcing>()).announced -= 1 };
        glib::ffi::GFALSE
    }

    #[test]
    fn reading_glibs_poll_leaves_no_source_prepared_without_its_check() {
        let context = glib::MainContext::new();
        let mut functions = glib::ffi::GSourceFuncs { prepare: Some(announce), check: Some(withdraw), dispatch: None, finalize: None, closure_callback: None, closure_marshal: None };
        // SAFETY: `functions` outlives the source, destroyed below; GLib allocates and zeroes the size asked for, whose
        // first field is the GSource, and this thread alone uses the context.
        unsafe {
            let source = glib::ffi::g_source_new(&mut functions, size_of::<Announcing>() as u32);
            glib::ffi::g_source_attach(source, context.to_glib_none().0);
            let poll = super::glib_poll(&context).unwrap();
            let Announcing { announced, prepared, .. } = std::ptr::read(source.cast::<Announcing>());
            glib::ffi::g_source_destroy(source);
            glib::ffi::g_source_unref(source);
            assert!(!poll.ready);
            assert_eq!((prepared, announced), (1, 0));
        }
    }

    #[test]
    fn the_doorbell_rings_once_when_an_armed_fd_is_ready() {
        let mut doorbell = Doorbell::new().unwrap();
        let (read, write) = pipe();
        doorbell.arm(readable(&read));
        assert!(!rings(&mut doorbell, std::time::Duration::from_millis(30)), "nothing is ready yet");
        write_byte(&write);
        assert!(rings(&mut doorbell, std::time::Duration::from_secs(2)));
        // The fd stays readable until GLib reads it; the doorbell waits for the next arm instead of ringing again.
        assert!(!rings(&mut doorbell, std::time::Duration::from_millis(30)));
        doorbell.arm(readable(&read));
        assert!(rings(&mut doorbell, std::time::Duration::from_secs(2)), "a new arm polls the set again");
    }

    #[test]
    fn an_arm_replaces_the_set_the_doorbell_polls() {
        let mut doorbell = Doorbell::new().unwrap();
        let (old_read, old_write) = pipe();
        let (new_read, new_write) = pipe();
        doorbell.arm(readable(&old_read));
        doorbell.arm(readable(&new_read));
        std::thread::sleep(std::time::Duration::from_millis(10));
        write_byte(&old_write);
        assert!(!rings(&mut doorbell, std::time::Duration::from_millis(30)), "the replaced set rings nothing");
        write_byte(&new_write);
        assert!(rings(&mut doorbell, std::time::Duration::from_secs(2)));
    }
}
