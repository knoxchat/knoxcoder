//! unattendedRestartScheduler.test.ts against a fixture that plays the caller: it runs the evaluations at the times the
//! steps ask for, and logs what upstream's fixture logs, without the telemetry outcomes the port does not send.

use super::*;

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
const VERSION: &str = "0123456789abcdef0123456789abcdef01234567";

struct Fixture {
    scheduler: Scheduler,
    now: Instant,
    next: Option<Instant>,
    log: Vec<&'static str>,
    awake: bool,
    enabled: bool,
    focused: bool,
    /// The version of the Ready update; `None` while the update service is in another state.
    update: Option<&'static str>,
    /// Blockers the window reports for consecutive checks; afterwards it reports none.
    window_blockers: Vec<Vec<&'static str>>,
    /// Like macOS, the idle state reports the lock only a second after the lock event.
    locked_at: Option<Instant>,
    on_battery: bool,
    thermal_state: &'static str,
    /// Whether the first restart finds a newer update, which postpones it.
    newer_update_on_restart: bool,
}

impl Fixture {
    fn new() -> Self {
        Fixture {
            scheduler: Scheduler::default(),
            now: Instant::now(),
            next: None,
            log: Vec::new(),
            awake: false,
            enabled: true,
            focused: true,
            update: Some(VERSION),
            window_blockers: Vec::new(),
            locked_at: None,
            on_battery: false,
            thermal_state: "nominal",
            newer_update_on_restart: false,
        }
    }

    fn lock(&mut self) {
        self.locked_at = Some(self.now);
        let step = self.scheduler.screen_locked(self.now, self.focused);
        self.follow(step);
    }

    fn unlock(&mut self) {
        self.locked_at = None;
        self.next = None;
        self.scheduler.screen_unlocked();
        self.sync_awake();
    }

    fn suspend(&mut self) {
        self.next = None;
        self.scheduler.suspended();
        self.sync_awake();
    }

    fn resume(&mut self) {
        let step = self.scheduler.resumed(self.now);
        self.follow(step);
    }

    fn switch_to_battery(&mut self) {
        self.on_battery = true;
        self.scheduler.power_changed(true, self.thermal_state);
        self.sync_awake();
    }

    fn change_thermal_state(&mut self, state: &'static str) {
        self.thermal_state = state;
        self.scheduler.power_changed(self.on_battery, state);
        self.sync_awake();
    }

    /// The update service's Ready, also what a vetoed shutdown puts back.
    fn set_update_ready(&mut self) {
        self.update = Some(VERSION);
        let step = self.scheduler.update_state_changed(self.now, true, false);
        self.follow(step);
    }

    fn wait(&mut self, duration: Duration) {
        let end = self.now + duration;
        while let Some(at) = self.next.filter(|at| *at <= end) {
            self.now = at;
            self.next = None;
            let checks = Checks {
                readiness: Readiness { blockers: if self.window_blockers.is_empty() { Vec::new() } else { self.window_blockers.remove(0) }, details: Default::default() },
                idle_state: if self.locked_at.is_some_and(|locked| self.now >= locked + SECOND) { "locked" } else { "active" },
                on_battery: self.on_battery,
                thermal_state: self.thermal_state,
            };
            let step = self.scheduler.evaluate(self.now, self.update, self.enabled, checks);
            self.follow(step);
        }
        self.now = end;
    }

    fn follow(&mut self, step: Step) {
        match step {
            Step::Nothing => {}
            Step::EvaluateAt(at) => self.next = Some(at),
            Step::Restart { in_background } => {
                self.log.push(if in_background { "quitAndInstall(background)" } else { "quitAndInstall(foreground)" });
                self.update = None;
                let newer_update = std::mem::take(&mut self.newer_update_on_restart);
                if newer_update {
                    // Overwriting: the update service downloads the newer update instead of restarting.
                    let step = self.scheduler.update_state_changed(self.now, false, false);
                    self.follow(step);
                }
                self.scheduler.restart_returned(!newer_update);
            }
        }
        self.sync_awake();
    }

    fn sync_awake(&mut self) {
        let awake = self.scheduler.keep_awake_until().is_some_and(|until| until > self.now);
        if awake != self.awake {
            self.awake = awake;
            self.log.push(if awake { "keepAwake" } else { "allowSleep" });
        }
    }
}

#[test]
fn keeps_the_machine_awake_from_the_lock_and_restarts_once_the_screen_has_been_locked_long_enough() {
    let mut fixture = Fixture::new();
    fixture.lock();
    fixture.wait(LOCKED_DURATION - 20 * SECOND);
    let before_threshold = fixture.log.clone();
    fixture.wait(MINUTE);
    assert_eq!(before_threshold, ["keepAwake"]);
    assert_eq!(fixture.log, ["keepAwake", "quitAndInstall(foreground)"]);
    assert_eq!(fixture.scheduler.pending.as_deref(), Some(VERSION));
}

/// "only measures eligibility when the setting is disabled": without telemetry, nothing runs.
#[test]
fn does_nothing_when_the_setting_is_disabled() {
    let mut fixture = Fixture { enabled: false, ..Fixture::new() };
    fixture.lock();
    fixture.wait(LOCKED_DURATION + 30 * MINUTE);
    assert_eq!(fixture.log, Vec::<&str>::new());
    assert_eq!(fixture.scheduler.pending, None);
}

#[test]
fn restores_the_windows_in_the_background_when_another_application_had_focus_when_the_screen_got_locked() {
    let mut fixture = Fixture { focused: false, ..Fixture::new() };
    fixture.scheduler.window_blurred(fixture.now);
    fixture.wait(5 * SECOND);
    fixture.lock();
    fixture.wait(LOCKED_DURATION + 20 * SECOND);
    assert_eq!(fixture.log, ["keepAwake", "quitAndInstall(background)"]);
}

#[test]
fn treats_a_window_that_lost_focus_as_the_screen_got_locked_as_focused() {
    let mut fixture = Fixture { focused: false, ..Fixture::new() };
    fixture.scheduler.window_blurred(fixture.now);
    fixture.wait(Duration::from_millis(500));
    fixture.lock();
    fixture.wait(LOCKED_DURATION + 20 * SECOND);
    assert_eq!(fixture.log, ["keepAwake", "quitAndInstall(foreground)"]);
}

#[test]
fn only_keeps_the_machine_awake_while_it_is_on_power() {
    let mut on_battery = Fixture { on_battery: true, ..Fixture::new() };
    let mut unplugged = Fixture::new();
    on_battery.lock();
    unplugged.lock();
    on_battery.wait(20 * SECOND);
    unplugged.wait(20 * SECOND);
    unplugged.switch_to_battery();
    on_battery.wait(LOCKED_DURATION);
    unplugged.wait(LOCKED_DURATION);
    on_battery.unlock();
    unplugged.unlock();
    assert_eq!(on_battery.log, Vec::<&str>::new());
    assert_eq!(unplugged.log, ["keepAwake", "allowSleep"]);
}

#[test]
fn lets_the_machine_sleep_as_soon_as_it_is_under_thermal_pressure_and_does_not_restart_then() {
    let mut fixture = Fixture::new();
    fixture.lock();
    fixture.wait(20 * SECOND);
    fixture.change_thermal_state("fair");
    let when_fair = fixture.log.clone();
    fixture.change_thermal_state("serious");
    let when_serious = fixture.log.clone();
    fixture.wait(LOCKED_DURATION);
    fixture.unlock();
    assert_eq!(when_fair, ["keepAwake"]);
    assert_eq!(when_serious, ["keepAwake", "allowSleep"]);
    assert_eq!(fixture.log, ["keepAwake", "allowSleep"]);
}

#[test]
fn retries_while_a_window_cannot_be_restored_and_restarts_once_it_can() {
    let mut fixture = Fixture { window_blockers: vec![vec!["terminal.runningProcess"], vec!["terminal.runningProcess"]], ..Fixture::new() };
    fixture.lock();
    fixture.wait(LOCKED_DURATION + 2 * MINUTE);
    assert_eq!(fixture.log, ["quitAndInstall(foreground)"]);
}

#[test]
fn retries_when_the_shutdown_is_vetoed() {
    let mut fixture = Fixture::new();
    fixture.lock();
    fixture.wait(LOCKED_DURATION + 20 * SECOND);
    fixture.set_update_ready();
    let after_veto = fixture.scheduler.pending.clone();
    fixture.wait(30 * SECOND);
    let before_retry = fixture.log.clone();
    fixture.wait(2 * MINUTE);
    assert_eq!(after_veto, None);
    assert_eq!(before_retry, ["keepAwake", "quitAndInstall(foreground)", "allowSleep"]);
    assert_eq!(fixture.log, ["keepAwake", "quitAndInstall(foreground)", "allowSleep", "quitAndInstall(foreground)"]);
    assert_eq!(fixture.scheduler.pending.as_deref(), Some(VERSION));
}

#[test]
fn restarts_once_a_newer_update_that_postponed_the_restart_is_ready() {
    let mut fixture = Fixture { newer_update_on_restart: true, ..Fixture::new() };
    fixture.lock();
    fixture.wait(LOCKED_DURATION + 20 * SECOND);
    let while_postponed = fixture.log.clone();
    let pending_while_postponed = fixture.scheduler.pending.clone();
    fixture.set_update_ready();
    fixture.wait(20 * SECOND);
    assert_eq!(while_postponed, ["keepAwake", "quitAndInstall(foreground)", "allowSleep"]);
    assert_eq!(pending_while_postponed, None);
    assert_eq!(fixture.log, ["keepAwake", "quitAndInstall(foreground)", "allowSleep", "quitAndInstall(foreground)"]);
}

#[test]
fn does_not_restart_again_for_an_update_that_the_last_unattended_restart_did_not_install() {
    let mut same_update = Fixture { scheduler: Scheduler::new(Some(VERSION.into())), ..Fixture::new() };
    let mut newer_update = Fixture { scheduler: Scheduler::new(Some("fedcba9876543210fedcba9876543210fedcba98".into())), ..Fixture::new() };
    for fixture in [&mut same_update, &mut newer_update] {
        fixture.lock();
        fixture.wait(LOCKED_DURATION + 20 * SECOND);
    }
    assert_eq!(same_update.log, Vec::<&str>::new());
    assert_eq!(newer_update.log, ["keepAwake", "quitAndInstall(foreground)"]);
}

#[test]
fn keeps_the_machine_awake_again_when_it_resumes_while_locked_and_restarts_the_clock() {
    let mut fixture = Fixture::new();
    fixture.lock();
    fixture.wait(LOCKED_DURATION - 20 * SECOND);
    fixture.suspend();
    fixture.wait(60 * MINUTE);
    fixture.resume();
    fixture.wait(LOCKED_DURATION - 20 * SECOND);
    let before_threshold = fixture.log.clone();
    fixture.wait(MINUTE);
    assert_eq!(before_threshold, ["keepAwake", "allowSleep", "keepAwake"]);
    assert_eq!(fixture.log, ["keepAwake", "allowSleep", "keepAwake", "quitAndInstall(foreground)"]);
}

#[test]
fn waits_for_the_update_to_be_ready() {
    let mut fixture = Fixture { update: None, ..Fixture::new() };
    fixture.lock();
    fixture.wait(LOCKED_DURATION + 60 * MINUTE);
    let before_ready = fixture.log.clone();
    fixture.set_update_ready();
    fixture.wait(20 * SECOND);
    assert_eq!(before_ready, Vec::<&str>::new());
    assert_eq!(fixture.log, ["quitAndInstall(foreground)"]);
}

#[test]
fn lets_the_machine_sleep_again_when_the_screen_is_unlocked_before_the_restart_is_due() {
    let mut fixture = Fixture::new();
    fixture.lock();
    fixture.wait(LOCKED_DURATION - 20 * SECOND);
    fixture.unlock();
    fixture.wait(60 * MINUTE);
    assert_eq!(fixture.log, ["keepAwake", "allowSleep"]);
}
