//! Starts an X11 window's frame as soon as it has something to show, instead
//! of at the next tick of its refresh timer.
//!
//! X11 has no compositor frame callback: upstream draws every frame from a
//! timer at the display's refresh rate (`X11Client::start_refresh_loop`), and
//! leaves `schedule_frame` and `frame_waker` as the platform's no-op defaults.
//! A keystroke, or new contents of a dynamic texture, waited for the next tick
//! before the frame that shows them even started: up to one refresh period,
//! half of one on average (8 ms at 60 Hz).
//!
//! Demand that arrives between two ticks now starts one frame right away from
//! a one-shot event-loop source, under three limits that keep the timer the
//! window's pace:
//!
//! - one pending start at a time, however many wakes come before it runs;
//! - none from inside a frame request: demand a frame raises while it is
//!   drawn, or a frame the window deferred (a throttled inactive window asks to
//!   be scheduled again), waits for the tick, as before, so a deferral cannot
//!   turn into a loop of immediate retries;
//! - none when the window presented during the last refresh period: steady
//!   demand (an animation, a page that keeps painting) stays on the timer's
//!   cadence, and the window presents at most about once per period plus one
//!   early frame after an idle period, so typing costs no more frames than the
//!   timer would draw.
//!
//! A hidden window has no period (its timer is stopped) and starts nothing.
//!
//! The refresh timer itself runs only while the window has frames to show, as
//! a compositor's frame callbacks do on Wayland: after `IDLE_TICKS_TO_PARK`
//! ticks in a row whose frame requests neither presented nor raised demand
//! the timer parks (`may_park`), so an idle window no longer wakes the main
//! thread at the display's rate, while a steady animation whose frames land
//! between ticks keeps its timer instead of parking and resuming each frame. GPUI
//! wakes the platform for every frame it wants (the invalidator's
//! `frame_waker` when the window turns dirty, `schedule_frame` for a present,
//! a next-frame callback or a throttled frame's retry): a wake while parked
//! always starts a frame right away and runs the timer again (`resume`).

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use calloop::{LoopHandle, timer::TimeoutAction, timer::Timer};
use gpui::{FrameRequestSource, PlatformFrameSignal, RequestFrameOptions};
use gpui_util::ResultExt as _;
use x11rb::protocol::xproto;

use crate::linux::X11ClientStatePtr;

/// When one X11 window may start a frame outside its refresh timer.
pub(crate) struct FrameDemand {
    loop_handle: LoopHandle<'static, ()>,
    client: X11ClientStatePtr,
    x_window: xproto::Window,
    /// A start is inserted in the event loop and has not run yet.
    pending: Cell<bool>,
    /// The window is inside its frame request callback.
    in_request: Cell<bool>,
    /// When the window last drew to its surface.
    last_present: Cell<Option<Instant>>,
    /// The refresh timer's period while it runs; `None` while the window is hidden.
    period: Cell<Option<Duration>>,
    /// The refresh timer is parked: the window showed nothing on its last tick.
    parked: Cell<bool>,
    /// A wake came since the current tick's frame request started (`begin_tick`).
    woken: Cell<bool>,
    /// Ticks in a row that showed nothing and were asked for nothing.
    idle_ticks: Cell<u32>,
}

/// How many idle ticks in a row park the refresh timer: about 50 ms at 60 Hz.
pub(crate) const IDLE_TICKS_TO_PARK: u32 = 3;

/// What `may_park` compares: the window's last present when its tick began.
pub(crate) struct Tick(Option<Instant>);

impl FrameDemand {
    pub(crate) fn new(
        loop_handle: LoopHandle<'static, ()>,
        client: X11ClientStatePtr,
        x_window: xproto::Window,
    ) -> Rc<Self> {
        Rc::new(Self {
            loop_handle,
            client,
            x_window,
            pending: Cell::new(false),
            in_request: Cell::new(false),
            last_present: Cell::new(None),
            period: Cell::new(None),
            parked: Cell::new(false),
            woken: Cell::new(false),
            idle_ticks: Cell::new(0),
        })
    }

    /// Records the refresh timer's period when it starts, `None` when it stops.
    pub(crate) fn set_period(&self, period: Option<Duration>) {
        self.period.set(period);
        if period.is_none() {
            self.parked.set(false);
        }
    }

    /// Records whether the refresh timer is parked (`may_park`) or runs.
    pub(crate) fn set_parked(&self, parked: bool) {
        self.parked.set(parked);
        self.idle_ticks.set(0);
    }

    #[cfg(test)]
    pub(crate) fn is_parked(&self) -> bool {
        self.parked.get()
    }

    /// Called as a refresh tick starts, before its frame request.
    pub(crate) fn begin_tick(&self) -> Tick {
        self.woken.set(false);
        Tick(self.last_present.get())
    }

    /// Whether the tick that `begin_tick` began is the `IDLE_TICKS_TO_PARK`th in
    /// a row that showed nothing and that nothing asked a frame of since: its
    /// timer may park until the next wake.
    pub(crate) fn may_park(&self, tick: Tick) -> bool {
        if self.woken.get() || self.last_present.get() != tick.0 {
            self.idle_ticks.set(0);
            return false;
        }
        self.idle_ticks.set(self.idle_ticks.get() + 1);
        self.idle_ticks.get() >= IDLE_TICKS_TO_PARK
    }

    /// Records that the window drew to its surface at `now`.
    pub(crate) fn presented(&self, now: Instant) {
        self.last_present.set(Some(now));
    }

    /// Runs the window's frame request callback; wakes during it start nothing.
    pub(crate) fn during_request<R>(&self, request: impl FnOnce() -> R) -> R {
        let outer = self.in_request.replace(true);
        let result = request();
        self.in_request.set(outer);
        result
    }

    /// Whether a wake at `now` starts a frame right away. A parked window's
    /// wake always does: no tick is coming to take it.
    pub(crate) fn should_start(&self, now: Instant) -> bool {
        if self.pending.get() || self.in_request.get() {
            return false;
        }
        let Some(period) = self.period.get() else {
            return false;
        };
        if self.parked.get() {
            return true;
        }
        self.last_present
            .get()
            .is_none_or(|at| now.saturating_duration_since(at) >= period)
    }

    /// Inserts a one-shot source that runs `start` on the event loop's next
    /// turn, when the window may start a frame now (`should_start`).
    pub(crate) fn wake_with(self: &Rc<Self>, start: impl FnOnce() + 'static) {
        self.woken.set(true);
        if !self.should_start(Instant::now()) {
            return;
        }
        self.pending.set(true);
        let demand = self.clone();
        let mut start = Some(start);
        let inserted = self
            .loop_handle
            .insert_source(Timer::immediate(), move |_, (), ()| {
                demand.pending.set(false);
                if let Some(start) = start.take() {
                    start();
                }
                TimeoutAction::Drop
            });
        if inserted.log_err().is_none() {
            self.pending.set(false);
        }
    }

    /// Starts a frame of the window right away when it may (`wake_with`): a
    /// frame request as the refresh timer's tick makes one, then the X events
    /// the draw left queued, as the tick handles them.
    pub(crate) fn wake(self: &Rc<Self>) {
        let (client, x_window) = (self.client.clone(), self.x_window);
        self.wake_with(move || {
            let Some(client) = client.get_client() else {
                return;
            };
            // A parked timer runs again from one period after this frame.
            client.resume_refresh_loop(x_window);
            let (window, xcb_connection) = {
                let state = client.0.borrow();
                (
                    state.windows.get(&x_window).map(|window| (**window).clone()),
                    state.xcb_connection.clone(),
                )
            };
            let Some(window) = window else {
                return;
            };
            window.refresh(RequestFrameOptions {
                require_presentation: false,
                force_render: false,
                signal_at: PlatformFrameSignal::capture(Instant::now),
                signal_source: FrameRequestSource::LocalSchedule,
            });
            client.process_x11_events(&xcb_connection).log_err();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calloop::EventLoop;

    const PERIOD: Duration = Duration::from_micros(16_667);

    fn demand(event_loop: &EventLoop<'static, ()>) -> Rc<FrameDemand> {
        let demand = FrameDemand::new(event_loop.handle(), X11ClientStatePtr(std::rc::Weak::new()), 1);
        demand.set_period(Some(PERIOD));
        demand
    }

    fn turn(event_loop: &mut EventLoop<'static, ()>) {
        event_loop
            .dispatch(Some(Duration::ZERO), &mut ())
            .expect("the loop dispatches");
    }

    #[test]
    fn demand_between_ticks_starts_one_frame_on_the_next_turn() {
        let mut event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        let starts = Rc::new(Cell::new(0));
        for _ in 0..3 {
            let starts = starts.clone();
            demand.wake_with(move || starts.set(starts.get() + 1));
        }
        assert_eq!(starts.get(), 0, "a wake never draws re-entrantly");
        turn(&mut event_loop);
        assert_eq!(starts.get(), 1, "wakes before the start run coalesce into one");
        turn(&mut event_loop);
        assert_eq!(starts.get(), 1, "the start is one-shot");
    }

    #[test]
    fn a_wake_inside_a_frame_request_waits_for_the_tick() {
        let mut event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        let starts = Rc::new(Cell::new(0));
        demand.during_request(|| {
            let starts = starts.clone();
            demand.wake_with(move || starts.set(starts.get() + 1));
        });
        turn(&mut event_loop);
        assert_eq!(starts.get(), 0);
        assert!(demand.should_start(Instant::now()), "the request ended");
    }

    #[test]
    fn a_window_that_presented_within_a_period_waits_for_the_tick() {
        let event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        let now = Instant::now();
        assert!(demand.should_start(now), "never presented");
        demand.presented(now);
        assert!(!demand.should_start(now + PERIOD / 2));
        assert!(demand.should_start(now + PERIOD));
    }

    #[test]
    fn a_hidden_window_starts_nothing() {
        let event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        demand.set_period(None);
        assert!(!demand.should_start(Instant::now()));
    }

    /// Runs `idle` ticks that show nothing; whether the last one may park.
    fn idle_ticks(demand: &FrameDemand, idle: u32) -> bool {
        (0..idle).map(|_| demand.may_park(demand.begin_tick())).last().unwrap_or(false)
    }

    #[test]
    fn idle_ticks_in_a_row_park_the_timer() {
        let event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        demand.presented(Instant::now());
        assert!(!idle_ticks(&demand, IDLE_TICKS_TO_PARK - 1));
        assert!(demand.may_park(demand.begin_tick()));
    }

    #[test]
    fn a_tick_that_presented_keeps_the_timer() {
        let event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        idle_ticks(&demand, IDLE_TICKS_TO_PARK - 1);
        let tick = demand.begin_tick();
        demand.presented(Instant::now());
        assert!(!demand.may_park(tick));
        assert!(!idle_ticks(&demand, IDLE_TICKS_TO_PARK - 1), "a present starts the count again");
    }

    #[test]
    fn frames_landing_between_ticks_keep_the_timer() {
        let event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        // A page painting at the display's rate: each frame starts between two ticks, every other tick shows nothing.
        for _ in 0..10 {
            assert!(!demand.may_park(demand.begin_tick()));
            let tick = demand.begin_tick();
            demand.presented(Instant::now());
            assert!(!demand.may_park(tick));
        }
    }

    #[test]
    fn a_wake_during_the_tick_keeps_the_timer() {
        let event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        let tick = demand.begin_tick();
        // A throttled frame's retry, or a view dirtied while drawing: raised inside the request, it waits for a tick.
        demand.during_request(|| demand.wake_with(|| {}));
        assert!(!demand.may_park(tick));
    }

    #[test]
    fn a_wake_the_tick_would_take_keeps_the_timer() {
        let event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        let now = Instant::now();
        demand.presented(now);
        let tick = demand.begin_tick();
        // An X event handled after the tick's frame: the window presented within a period, so it waits for the tick.
        demand.wake_with(|| {});
        assert!(!demand.may_park(tick));
    }

    #[test]
    fn a_parked_window_starts_a_frame_on_any_wake() {
        let mut event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        let now = Instant::now();
        demand.presented(now);
        assert!(!demand.should_start(now), "presented within a period: the tick takes it");
        demand.set_parked(true);
        assert!(demand.should_start(now), "no tick is coming");
        let starts = Rc::new(Cell::new(0));
        let counted = starts.clone();
        demand.wake_with(move || counted.set(counted.get() + 1));
        turn(&mut event_loop);
        assert_eq!(starts.get(), 1);
    }

    #[test]
    fn a_hidden_window_is_not_parked() {
        let event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        demand.set_parked(true);
        demand.set_period(None);
        assert!(!demand.is_parked());
        assert!(!demand.should_start(Instant::now()));
    }

    #[test]
    fn a_start_that_ran_lets_the_next_wake_start_again() {
        let mut event_loop = EventLoop::try_new().expect("a loop");
        let demand = demand(&event_loop);
        let starts = Rc::new(Cell::new(0));
        let wake = |demand: &Rc<FrameDemand>| {
            let starts = starts.clone();
            demand.wake_with(move || starts.set(starts.get() + 1));
        };
        wake(&demand);
        turn(&mut event_loop);
        wake(&demand);
        turn(&mut event_loop);
        assert_eq!(starts.get(), 2);
    }
}
