//! Demand-driven Windows frames, including idle device recovery and manipulation tails.

use super::device_wake::DeviceWake;
use crate::direct_manipulation::DirectManipulationHandler;
use crate::{DrawCoordinator, WindowsWindow, WindowsWindowInner};
use gpui::{DispatchEventResult, PlatformInput};
use gpui_util::ResultExt;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    Graphics::{
        Direct3D11::ID3D11Device,
        DirectManipulation::{DIRECTMANIPULATION_INERTIA, DIRECTMANIPULATION_RUNNING},
        Gdi::ValidateRect,
    },
    UI::WindowsAndMessaging::IsWindow,
};

/// How long a touchpad contact keeps Direct Manipulation updating before its gesture starts.
const CONTACT_POLL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct FrameWake {
    pending: parking_lot::Mutex<bool>,
    changed: parking_lot::Condvar,
}

impl FrameWake {
    pub(crate) fn request(&self) {
        *self.pending.lock() = true;
        // A replacement GPU thread may start before the previous one exits.
        self.changed.notify_all();
    }

    fn wait(&self, stopped: &AtomicBool, timeout: Option<Duration>) -> bool {
        let deadline = timeout.map(|duration| Instant::now() + duration);
        let mut pending = self.pending.lock();
        while !*pending && !stopped.load(Ordering::Acquire) {
            if let Some(deadline) = deadline {
                if self.changed.wait_until(&mut pending, deadline).timed_out() {
                    break;
                }
            } else {
                self.changed.wait(&mut pending);
            }
        }
        if stopped.load(Ordering::Acquire) {
            return false;
        }
        *pending = false;
        true
    }
}

fn poll_interval(device_notifications: bool, recheck_cloaked: bool) -> Option<Duration> {
    if recheck_cloaked {
        // DWM can uncloak a window without sending it a show or restore message.
        Some(Duration::from_millis(250))
    } else if !device_notifications {
        // Keep recovery available if Windows cannot register a device notification.
        Some(Duration::from_secs(1))
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameVisibility {
    Hidden,
    Cloaked,
    Presentable,
}

pub(crate) struct FramePass {
    pub(crate) presentable: bool,
    pub(crate) changed: bool,
    pub(crate) redraw: bool,
    pub(crate) recheck_cloaked: bool,
}

pub(crate) struct FrameRequest {
    // Last visibility sampled by the VSync worker.
    presentable: AtomicBool,
    pending: AtomicBool,
    wake: Arc<FrameWake>,
}

impl FrameRequest {
    pub(crate) fn new(wake: Arc<FrameWake>) -> Self {
        Self {
            presentable: AtomicBool::new(false),
            pending: AtomicBool::new(false),
            wake,
        }
    }

    pub(crate) fn request(&self) {
        // A request already pending has woken the worker, which has yet to take it.
        if !self.pending.swap(true, Ordering::AcqRel) {
            self.wake.request();
        }
    }

    /// Registration and visibility changes must wake the worker even if a hidden
    /// window already has a dirty frame parked.
    pub(crate) fn wake_for_frame(&self) {
        self.pending.store(true, Ordering::Release);
        self.wake.request();
    }

    pub(crate) fn poll(&self, visibility: impl FnOnce() -> FrameVisibility) -> FramePass {
        let visibility = visibility();
        let presentable = visibility == FrameVisibility::Presentable;
        let requested = presentable && self.take();
        let changed = self.presentable.swap(presentable, Ordering::Relaxed) != presentable;
        FramePass {
            presentable,
            changed,
            redraw: presentable && (requested || changed),
            recheck_cloaked: visibility == FrameVisibility::Cloaked
                && self.pending.load(Ordering::Acquire),
        }
    }

    pub(crate) fn take(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }
}

/// The VSync worker's side of the schedule: its wake, and the device-removal registration
/// that lets it sleep without polling for device loss.
pub(crate) struct Worker {
    wake: Arc<FrameWake>,
    device_wake: Option<DeviceWake>,
}

impl Worker {
    pub(crate) fn new(wake: Arc<FrameWake>, device: &ID3D11Device) -> Self {
        let device_wake = DeviceWake::start(device, &wake);
        Self { wake, device_wake }
    }

    pub(crate) fn wait(&self, stopped: &AtomicBool, recheck_cloaked: bool) -> bool {
        let timeout = poll_interval(self.device_wake.is_some(), recheck_cloaked);
        self.wake.wait(stopped, timeout)
    }

    /// Registers for removal of the device that replaced a lost one.
    pub(crate) fn watch(&mut self, device: &ID3D11Device) {
        self.device_wake = DeviceWake::start(device, &self.wake);
    }

    /// After the session's device monitor ran: registers for removal of the device it
    /// recreated, if it recreated one.
    pub(crate) fn watch_recovered(&mut self, device: &WatchedDevice) {
        if let Some(recovered) = device.0.lock().1.take() {
            self.watch(&recovered);
        }
    }
}

/// The device the VSync worker registers for removal: the session's device, and the one
/// zed#67885's device monitor recreated after a loss, until the worker takes it.
#[derive(Clone)]
pub(crate) struct WatchedDevice(Arc<parking_lot::Mutex<(ID3D11Device, Option<ID3D11Device>)>>);

impl WatchedDevice {
    pub(crate) fn new(graphics: &crate::graphics::GraphicsSession) -> Self {
        let device = gpui_renderer_d3d11::fast::device(graphics);
        Self(Arc::new(parking_lot::Mutex::new((device, None))))
    }

    /// Called from the device monitor's recovery callback with the new session snapshot.
    pub(crate) fn recovered(&self, graphics: &crate::graphics::GraphicsSession) {
        let device = gpui_renderer_d3d11::fast::device(graphics);
        let mut watched = self.0.lock();
        watched.0 = device.clone();
        watched.1 = Some(device);
    }

    pub(crate) fn device(&self) -> ID3D11Device {
        self.0.lock().0.clone()
    }
}

pub(crate) fn frame_wake(coordinator: &DrawCoordinator) -> Arc<FrameWake> {
    coordinator.fast_frame_wake.clone()
}

pub(crate) fn can_redraw(hwnd: HWND) -> bool {
    // SAFETY: IsWindow accepts stale handles. The main thread may destroy a window while the VSync thread still holds its handle;
    // skip it instead of letting the caller call RedrawWindow on an invalid HWND.
    unsafe { IsWindow(Some(hwnd)) }.as_bool()
}

/// A gap longer than this between frames means the worker woke from idle.
const IDLE_GAP: std::time::Duration = std::time::Duration::from_millis(40);

thread_local! {
    static LAST_FRAME: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// Waits for the VSync that paces the next frame on the VSync worker thread.
///
/// A worker woken from idle draws at once: DWM has nothing queued for the window, so the
/// Present lands at the next composition anyway, while `DwmFlush` after an idle period tends
/// to return early and fall back to sleeping a full interval. Frames that follow closely stay
/// on VSync, so continuous animation cannot spin.
pub(crate) fn next(vsync: &crate::vsync::VSyncProvider) -> gpui::FrameRequestSource {
    let idle = LAST_FRAME.get().is_none_or(|at| at.elapsed() > IDLE_GAP);
    let source = if idle {
        gpui::FrameRequestSource::LocalSchedule
    } else {
        vsync.wait_for_vsync()
    };
    LAST_FRAME.set(Some(Instant::now()));
    source
}

pub(crate) fn stop_vsync(stop: Arc<AtomicBool>, coordinator: &DrawCoordinator) {
    // Joining here would deadlock a worker sending a synchronous window message.
    stop.store(true, Ordering::Release);
    coordinator.fast_frame_wake.request();
}

pub(crate) fn new_request(coordinator: &DrawCoordinator) -> Arc<FrameRequest> {
    Arc::new(FrameRequest::new(coordinator.fast_frame_wake.clone()))
}

pub(crate) fn frame_waker(window: &WindowsWindow) -> Option<Rc<dyn Fn()>> {
    let request = window.state.fast_frame_request.clone();
    Some(Rc::new(move || request.request()))
}

pub(crate) fn schedule_frame(window: &WindowsWindow) {
    if window.state.fast_teardown.destroyed() {
        return;
    }
    window.state.fast_frame_request.request();
}

pub(crate) fn on_input(
    window: &WindowsWindow,
    mut callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>,
) {
    #[cfg(test)]
    let hwnd = gpui::PlatformWindow::get_raw_handle(window).0 as usize;
    window
        .state
        .callbacks
        .input
        .set(Some(Box::new(move |event| {
            #[cfg(test)]
            crate::fast::native_tests::input(hwnd);
            let result = callback(event);
            result
        })));
}

pub(crate) fn defer_draw(window: &WindowsWindowInner, handle: HWND) {
    // Validate nested paints now and retry at VSync instead of spinning a modal message loop.
    validate_current_paint(handle);
    window.state.fast_frame_request.request();
}

pub(crate) fn validate_current_paint(handle: HWND) {
    // Retire only the current paint, before callbacks can request another one.
    // A trailing ValidateRect would also erase a concurrent worker invalidation.
    unsafe {
        ValidateRect(Some(handle), None).ok().log_err();
    }
}

/// Keeps Direct Manipulation updating while a touchpad gesture may be in progress.
pub(crate) struct ManipulationFrames {
    request: Arc<FrameRequest>,
    contact_at: Cell<Option<Instant>>,
}

impl ManipulationFrames {
    pub(crate) fn new(request: Arc<FrameRequest>) -> Self {
        Self {
            request,
            contact_at: Cell::new(None),
        }
    }

    pub(crate) fn contact(&self) {
        self.contact_at.set(Some(Instant::now()));
        self.request.request();
    }
}

pub(crate) fn update_manipulation(handler: &DirectManipulationHandler) {
    let frames = &handler.fast_manipulation;
    unsafe {
        handler.update_manager.Update(None).log_err();
        let running = handler.viewport.GetStatus().is_ok_and(|status| {
            status == DIRECTMANIPULATION_RUNNING || status == DIRECTMANIPULATION_INERTIA
        });
        if running {
            frames.contact_at.set(None);
        }
        // Direct Manipulation consumes a contact's pointer messages, so until the gesture
        // starts nothing else requests the frames that run Update.
        let contact = frames
            .contact_at
            .get()
            .is_some_and(|at| at.elapsed() < CONTACT_POLL);
        if running || contact {
            frames.request.request();
        } else {
            frames.contact_at.set(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameRequest, FrameVisibility::*, FrameWake, poll_interval};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    #[test]
    fn window_registration_schedules_initial_frame() {
        for (requested, consumed) in [(false, false), (true, false), (true, true)] {
            let wake = Arc::new(FrameWake::default());
            let request = FrameRequest::new(wake.clone());
            if requested {
                request.request();
                assert!(wake.wait(&AtomicBool::new(false), None));
            }
            if consumed {
                assert!(request.take());
            }
            request.wake_for_frame();
            assert!(*wake.pending.lock());
            assert!(wake.wait(&AtomicBool::new(false), None));
            assert!(request.take());
            assert!(!request.take());
            assert!(!*wake.pending.lock());
        }
    }

    #[test]
    fn hidden_dirty_frames_coalesce_until_show_wakes_the_worker() {
        let wake = Arc::new(FrameWake::default());
        let request = FrameRequest::new(wake.clone());
        request.wake_for_frame();
        assert!(wake.wait(&AtomicBool::new(false), None));
        assert!(!request.poll(|| Hidden).redraw);
        for _ in 0..100 {
            request.request();
            assert!(!*wake.pending.lock());
        }
        request.wake_for_frame();
        assert!(*wake.pending.lock());
        assert!(wake.wait(&AtomicBool::new(false), None));
        assert!(request.poll(|| Presentable).redraw);
        assert!(!request.poll(|| Presentable).redraw);
    }

    #[test]
    fn a_parked_frame_redraws_once_after_uncloak_without_another_wake() {
        let wake = Arc::new(FrameWake::default());
        let request = FrameRequest::new(wake.clone());
        let stop = Arc::new(AtomicBool::new(false));
        request.wake_for_frame();
        assert!(wake.wait(&stop, None));
        let pass = request.poll(|| Cloaked);
        assert!(!pass.redraw);
        let timeout = poll_interval(true, pass.recheck_cloaked);
        assert_eq!(timeout, Some(Duration::from_millis(250)));
        assert!(!*wake.pending.lock());

        let (tx, rx) = mpsc::channel();
        let worker = {
            let wake = wake.clone();
            let stop = stop.clone();
            thread::spawn(move || {
                let started = std::time::Instant::now();
                let ready = wake.wait(&stop, timeout);
                tx.send((ready, started.elapsed())).unwrap();
            })
        };
        let result = rx.recv_timeout(Duration::from_secs(2));
        stop.store(true, Ordering::Release);
        wake.request();
        worker.join().unwrap();
        let (ready, elapsed) = result.expect("a cloaked frame must be rechecked");
        assert!(ready);
        assert!(
            elapsed >= Duration::from_millis(200),
            "early wake after {elapsed:?}"
        );
        let visible = request.poll(|| Presentable);
        assert!(visible.redraw);
        assert!(!visible.recheck_cloaked);
        assert!(!request.poll(|| Presentable).redraw);
    }

    #[test]
    fn only_cloaked_windows_with_pending_frames_need_a_recheck() {
        let request = FrameRequest::new(Arc::new(FrameWake::default()));
        assert!(!request.poll(|| Cloaked).recheck_cloaked);
        request.request();
        assert!(!request.poll(|| Hidden).recheck_cloaked);
        assert!(request.poll(|| Cloaked).recheck_cloaked);
        assert!(request.poll(|| Cloaked).recheck_cloaked);
        assert!(!request.poll(|| Hidden).recheck_cloaked);
        assert_eq!(poll_interval(true, false), None);
        assert_eq!(poll_interval(false, false), Some(Duration::from_secs(1)));
        assert_eq!(poll_interval(false, true), Some(Duration::from_millis(250)));
    }

    #[test]
    fn a_show_racing_the_visibility_check_keeps_its_request() {
        let wake = Arc::new(FrameWake::default());
        let request = FrameRequest::new(wake.clone());
        request.wake_for_frame();
        assert!(wake.wait(&AtomicBool::new(false), None));
        let hidden = request.poll(|| {
            request.wake_for_frame();
            Hidden
        });
        assert!(!hidden.redraw);
        assert!(*wake.pending.lock());
        assert!(request.take());
    }

    #[test]
    fn restoring_a_window_redraws_once_even_if_another_window_woke_the_worker() {
        let request = FrameRequest::new(Arc::new(FrameWake::default()));
        request.wake_for_frame();
        assert!(request.poll(|| Presentable).redraw);
        request.request();
        assert!(!request.poll(|| Hidden).redraw);
        assert!(request.poll(|| Presentable).redraw);
        assert!(!request.poll(|| Presentable).redraw);
    }

    #[test]
    fn requests_coalesce_without_invalidating_other_windows() {
        let wake = Arc::new(FrameWake::default());
        let first = FrameRequest::new(wake.clone());
        let second = FrameRequest::new(wake.clone());
        first.request();
        first.request();
        assert!(first.take());
        assert!(!first.take());
        assert!(!second.take());
        assert!(wake.wait(&AtomicBool::new(false), None));
        assert!(!*wake.pending.lock());
    }

    #[test]
    fn stop_wakes_a_sleeping_worker() {
        let wake = Arc::new(FrameWake::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let worker = {
            let wake = wake.clone();
            let stop = stop.clone();
            thread::spawn(move || {
                tx.send(wake.wait(&stop, None)).unwrap();
            })
        };
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(20)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        stop.store(true, Ordering::Release);
        wake.request();
        assert!(!rx.recv_timeout(Duration::from_secs(2)).unwrap());
        worker.join().unwrap();
    }

    #[test]
    fn replacement_worker_cannot_consume_the_old_workers_stop() {
        let wake = Arc::new(FrameWake::default());
        let old_stop = Arc::new(AtomicBool::new(false));
        let new_stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let workers = [(true, old_stop.clone()), (false, new_stop)].map(|(old, stop)| {
            let wake = wake.clone();
            let tx = tx.clone();
            thread::spawn(move || {
                tx.send((old, wake.wait(&stop, None))).unwrap();
            })
        });
        old_stop.store(true, Ordering::Release);
        wake.request();
        let mut results = [
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        ];
        results.sort_by_key(|(old, _)| *old);
        assert_eq!(results, [(false, true), (true, false)]);
        for worker in workers {
            worker.join().unwrap();
        }
    }
}
