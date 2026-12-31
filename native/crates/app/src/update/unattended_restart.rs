//! platform/update/electron-main/unattendedRestartScheduler.ts: restarts to apply a downloaded update once the screen
//! has been locked for a minute, while every window can be restored exactly as it is. The caller owns the timers and
//! the OS: it passes the power events in, evaluates when a step asks, and keeps the machine awake while
//! `keep_awake_until` is ahead. No telemetry is sent (port/notes.md Privacy), so with `update.restartWhenIdle` off
//! nothing runs, as upstream's does at telemetry level NONE, and the outcomes upstream reports are not kept.

use std::time::{Duration, Instant};

use crate::workbench::unattended_restart::{Readiness, describe_blockers};

/// `UNATTENDED_RESTART_LOCKED_DURATION`.
pub const LOCKED_DURATION: Duration = Duration::from_secs(60);
/// Lets the machine sleep again when the restart does not happen in time.
pub const KEEP_AWAKE_LIMIT: Duration = Duration::from_secs(3 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60);
/// Some platforms blur the focused window right before they report the screen lock.
const FOCUS_LOSS_AT_LOCK_GRACE_PERIOD: Duration = Duration::from_secs(1);

/// What the caller does next.
#[derive(Debug, PartialEq)]
pub enum Step {
    Nothing,
    EvaluateAt(Instant),
    /// `quitAndInstall({ unattended: true, relaunchInBackground })`, then `restart_returned`.
    Restart { in_background: bool },
}

/// What an evaluation reads: the windows' readiness with the app's own blockers, and the system state.
pub struct Checks {
    pub readiness: Readiness,
    /// `getSystemIdleState`, which reports the lock only shortly after the lock event.
    pub idle_state: &'static str,
    pub on_battery: bool,
    pub thermal_state: &'static str,
}

#[derive(Default)]
pub struct Scheduler {
    locked_since: Option<Instant>,
    active_when_locked: bool,
    last_window_blur: Option<Instant>,
    last_blockers: Option<Vec<&'static str>>,
    checked_since_lock: bool,
    done: bool,
    /// `pendingRestart.toVersion`: the update an unattended restart is under way for. While it is set, the windows
    /// are restored exactly on the next start (`restoreExactlyOnNextStartup`).
    pub pending: Option<String>,
    keep_awake_since: Option<Instant>,
    /// An update the last unattended restart did not install.
    failed_update_version: Option<String>,
}

fn is_under_thermal_pressure(state: &str) -> bool {
    matches!(state, "serious" | "critical")
}

impl Scheduler {
    pub fn new(failed_update_version: Option<String>) -> Self {
        Scheduler { failed_update_version, ..Scheduler::default() }
    }

    pub fn window_blurred(&mut self, now: Instant) {
        self.last_window_blur = Some(now);
    }

    /// `onDidLockScreen`: evaluates right away, to keep the machine awake when everything would work.
    pub fn screen_locked(&mut self, now: Instant, window_focused: bool) -> Step {
        self.locked_since = Some(now);
        self.active_when_locked = window_focused || self.last_window_blur.is_some_and(|blur| now - blur <= FOCUS_LOSS_AT_LOCK_GRACE_PERIOD);
        self.last_blockers = None;
        self.checked_since_lock = false;
        self.done = false;
        self.schedule(now)
    }

    /// `onDidUnlockScreen`: the caller drops the scheduled evaluation and cancels a restart that still checks for a
    /// newer update.
    pub fn screen_unlocked(&mut self) {
        self.locked_since = None;
        self.allow_sleep("the screen got unlocked");
    }

    /// `onDidSuspend`: the caller cancels as on unlock.
    pub fn suspended(&mut self) {
        self.allow_sleep("the machine went to sleep anyway, for example because the lid got closed");
    }

    /// `onDidResume`: the user might be about to return, so the clock starts again.
    pub fn resumed(&mut self, now: Instant) -> Step {
        if self.locked_since.is_none() {
            return Step::Nothing;
        }
        self.locked_since = Some(now);
        self.checked_since_lock = false;
        self.schedule(now)
    }

    /// `onDidSwitchToBattery` and a thermal state change: the caller cancels a restart under way when this is true.
    pub fn power_changed(&mut self, on_battery: bool, thermal_state: &str) -> bool {
        let reason = if on_battery { "the machine runs on battery" } else { "the machine is under thermal pressure" };
        let constrained = on_battery || is_under_thermal_pressure(thermal_state);
        if constrained {
            self.allow_sleep(reason);
        }
        constrained
    }

    /// `updateService.onStateChange`: `ready` back while a restart is pending is a vetoed shutdown.
    pub fn update_state_changed(&mut self, now: Instant, ready: bool, restarting: bool) -> Step {
        if !ready {
            if !restarting {
                self.allow_sleep("the update is no longer ready");
            }
            return Step::Nothing;
        }
        if self.pending.is_none() {
            return self.schedule(now);
        }
        eprintln!("[update] update#unattendedRestart - the restart was vetoed");
        self.pending = None;
        self.allow_sleep("the restart was vetoed");
        self.done = false;
        self.last_blockers = Some(vec!["shutdown.vetoed"]);
        self.schedule(now + RETRY_INTERVAL)
    }

    /// `evaluate`: `update` is the version of the Ready update, `enabled` is `update.restartWhenIdle`.
    pub fn evaluate(&mut self, now: Instant, update: Option<&str>, enabled: bool, checks: Checks) -> Step {
        let (Some(locked_since), Some(update)) = (self.locked_since, update) else { return Step::Nothing };
        if self.done || !enabled {
            return Step::Nothing;
        }
        let due_at = locked_since + LOCKED_DURATION;
        let is_due = now >= due_at;
        if !is_due && self.checked_since_lock {
            return Step::EvaluateAt(due_at);
        }
        self.checked_since_lock = true;
        let readiness = self.blockers(is_due, update, checks);
        if !readiness.blockers.is_empty() {
            self.allow_sleep("the restart is blocked");
            // Retried every minute, so only changes are logged.
            if self.last_blockers.as_ref() != Some(&readiness.blockers) {
                eprintln!("[update] update#unattendedRestart - not restarting: {}", describe_blockers(&readiness));
            }
            self.last_blockers = Some(readiness.blockers);
            return Step::EvaluateAt(if is_due { now + RETRY_INTERVAL } else { due_at });
        }
        self.last_blockers = Some(Vec::new());
        if !is_due {
            self.keep_machine_awake(now);
            return Step::EvaluateAt(due_at);
        }
        self.done = true;
        let in_background = !self.active_when_locked;
        eprintln!("[update] update#unattendedRestart - restarting {} to apply the update while the screen is locked", if in_background { "in the background" } else { "in the foreground" });
        self.pending = Some(update.to_owned());
        Step::Restart { in_background }
    }

    /// After `quitAndInstall` returned: unless the update service is Restarting, a newer update postponed the
    /// restart (a veto comes later, as `update_state_changed`).
    pub fn restart_returned(&mut self, restarting: bool) {
        if !restarting {
            self.pending = None;
            self.done = false;
        }
    }

    /// While this is ahead, the machine must not go to sleep (`powerSaveBlocker` `prevent-app-suspension`).
    pub fn keep_awake_until(&self) -> Option<Instant> {
        self.keep_awake_since.map(|since| since + KEEP_AWAKE_LIMIT)
    }

    /// `keepAwakeLimit`: the caller's timer at `keep_awake_until`.
    pub fn keep_awake_limit_reached(&mut self) {
        self.allow_sleep("the restart did not happen in time");
    }

    /// `getBlockers` past the windows' answers, which the caller already put in `readiness`.
    fn blockers(&self, is_due: bool, update: &str, checks: Checks) -> Readiness {
        let mut readiness = checks.readiness;
        let system = [
            (self.failed_update_version.as_deref() == Some(update), "update.installFailed"),
            // The check right after the lock event relies on that event.
            (is_due && checks.idle_state != "locked", "system.notLocked"),
            (checks.on_battery, "system.onBatteryPower"),
            (is_under_thermal_pressure(checks.thermal_state), "system.thermalPressure"),
        ];
        for (blocks, blocker) in system {
            if blocks && !readiness.blockers.contains(&blocker) {
                readiness.blockers.push(blocker);
            }
        }
        readiness.blockers.sort_unstable();
        readiness
    }

    fn schedule(&self, at: Instant) -> Step {
        if self.locked_since.is_none() || self.done {
            return Step::Nothing;
        }
        Step::EvaluateAt(at)
    }

    fn keep_machine_awake(&mut self, now: Instant) {
        if self.keep_awake_since.is_none() {
            self.keep_awake_since = Some(now);
            eprintln!("[update] update#unattendedRestart - keeping the machine awake until the restart is due");
        }
    }

    fn allow_sleep(&mut self, reason: &str) {
        if self.keep_awake_since.take().is_some() {
            eprintln!("[update] update#unattendedRestart - letting the machine sleep again: {reason}");
        }
    }
}

#[cfg(test)]
mod tests;
