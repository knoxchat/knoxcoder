//! IPowerService on Linux over D-Bus, as Chromium: idle time from Mutter's IdleMonitor or the ScreenSaver service,
//! lock state and sleep events from logind, the power source from UPower, blockers as ScreenSaver and logind
//! inhibitors. Electron has no thermal state and only the suspend, resume and shutdown events on Linux.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, Once};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedSender;
use zbus::{Connection, OwnedFd, OwnedVariant, Proxy, block_on};

use super::PowerEvent;

// zbus 6 has no blocking API: each call runs in `zbus::block_on`, and zruntime's helper thread runs these connections in between.
static SYSTEM: LazyLock<Option<Connection>> = LazyLock::new(|| block_on(Connection::system()).ok());
static SESSION: LazyLock<Option<Connection>> = LazyLock::new(|| block_on(Connection::session()).ok());

const LOGIND: &str = "org.freedesktop.login1";
const APP_NAME: &str = "Electron";

fn proxy(bus: &'static Option<Connection>, destination: &'static str, path: &'static str, interface: &'static str) -> Option<Proxy<'static>> {
    block_on(Proxy::new(bus.as_ref()?, destination, path, interface)).ok()
}

fn screen_saver() -> Option<Proxy<'static>> {
    proxy(&SESSION, "org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver")
}

fn logind() -> Option<Proxy<'static>> {
    proxy(&SYSTEM, LOGIND, "/org/freedesktop/login1", "org.freedesktop.login1.Manager")
}

/// powerMonitor.getSystemIdleTime: whole seconds since the last input event, 0 without an idle monitor on the bus.
pub fn system_idle_time() -> u64 {
    let mutter = proxy(&SESSION, "org.gnome.Mutter.IdleMonitor", "/org/gnome/Mutter/IdleMonitor/Core", "org.gnome.Mutter.IdleMonitor");
    if let Some(milliseconds) = mutter.and_then(|mutter| block_on(mutter.call::<_, _, u64>("GetIdletime", &())).ok()) {
        return milliseconds / 1000;
    }
    screen_saver().and_then(|screen_saver| block_on(screen_saver.call::<_, _, u32>("GetSessionIdleTime", &())).ok()).map_or(0, u64::from)
}

pub(super) fn screen_locked() -> bool {
    let session = proxy(&SYSTEM, LOGIND, "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session");
    session.and_then(|session| block_on(session.get_property::<bool>("LockedHint")).ok()).unwrap_or(false)
}

pub fn thermal_state() -> &'static str {
    "unknown"
}

/// powerMonitor.isOnBatteryPower: UPower's `OnBattery`.
pub fn on_battery_power() -> bool {
    let upower = proxy(&SYSTEM, "org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower");
    upower.and_then(|upower| block_on(upower.get_property::<bool>("OnBattery")).ok()).unwrap_or(false)
}

/// A ScreenSaver inhibit cookie for `prevent-display-sleep`, a logind `sleep` inhibitor fd for the rest; `None` when
/// the bus refuses, while the blocker id still counts as started, as Electron's map of ids does.
pub(super) type Assertion = Option<Inhibitor>;

pub(super) enum Inhibitor {
    ScreenSaver(u32),
    // Logind releases the inhibitor when the fd closes.
    Logind(#[allow(dead_code, reason = "held only to keep the fd open")] OwnedFd),
}

pub(super) fn create_assertion(blocker_type: &str) -> Option<Assertion> {
    let reason = "Power save blocker";
    let inhibitor = match blocker_type {
        "prevent-display-sleep" => screen_saver().and_then(|screen_saver| block_on(screen_saver.call("Inhibit", &(APP_NAME, reason))).ok()).map(Inhibitor::ScreenSaver),
        _ => logind().and_then(|logind| block_on(logind.call("Inhibit", &("sleep", APP_NAME, reason, "block"))).ok()).map(Inhibitor::Logind),
    };
    Some(inhibitor)
}

pub(super) fn release_assertion(assertion: Assertion) {
    if let Some(Inhibitor::ScreenSaver(cookie)) = assertion
        && let Some(screen_saver) = screen_saver()
    {
        drop(block_on(screen_saver.call::<_, _, ()>("UnInhibit", &(cookie,))));
    }
}

static EVENTS: Mutex<Vec<UnboundedSender<PowerEvent>>> = Mutex::new(Vec::new());
static OBSERVING: Once = Once::new();

/// powerMonitor's Linux events as ExtHostPower methods: logind's `PrepareForSleep` as suspend and resume,
/// `PrepareForShutdown` as shutdown. The watching thread lives as long as the app.
pub fn watch(events: UnboundedSender<PowerEvent>) {
    EVENTS.lock().unwrap().push(events);
    OBSERVING.call_once(|| {
        std::thread::spawn(observe_power_events);
    });
}

fn observe_power_events() {
    let Some(logind) = logind() else { return };
    block_on(async {
        let Ok(mut signals) = logind.receive_all_signals().await else { return };
        while let Some(message) = signals.next().await {
            dispatch_power_signal(&message);
        }
    });
}

fn dispatch_power_signal(message: &zbus::Message) {
    let header = message.header();
    let starting = message.body().deserialize::<bool>().unwrap_or(false);
    let event = match (header.member().map(|member| member.as_str()), starting) {
        (Some("PrepareForSleep"), true) => "$onDidSuspend",
        (Some("PrepareForSleep"), false) => "$onDidResume",
        (Some("PrepareForShutdown"), true) => "$onWillShutdown",
        _ => return,
    };
    EVENTS.lock().unwrap().retain(|events| events.unbounded_send((event, Vec::new())).is_ok());
}

/// Chromium's `prefers-reduced-motion` on Linux: GTK's `gtk-enable-animations` off, which the desktop portal's
/// `org.gnome.desktop.interface enable-animations` setting carries. Kept up to date by `watch_accessibility_display`.
static ANIMATIONS_DISABLED: AtomicBool = AtomicBool::new(false);

pub fn animations_disabled() -> bool {
    ANIMATIONS_DISABLED.load(Ordering::Relaxed)
}

/// Electron's `nativeTheme` `updated` for `prefersReducedMotion`: the portal's `enable-animations` changed. Call once.
pub fn watch_accessibility_display(changed: UnboundedSender<()>) {
    std::thread::spawn(move || {
        let Some(settings) = proxy(&SESSION, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings") else { return };
        block_on(async {
            let enabled = settings.call::<_, _, OwnedVariant>("ReadOne", &(INTERFACE_SETTINGS, ENABLE_ANIMATIONS)).await.ok().and_then(|value| bool::try_from(value).ok());
            ANIMATIONS_DISABLED.store(enabled == Some(false), Ordering::Relaxed);
            let Ok(mut changes) = settings.receive_signal("SettingChanged").await else { return };
            while let Some(message) = changes.next().await {
                let Ok((namespace, key, value)) = message.body().deserialize::<(String, String, OwnedVariant)>() else { continue };
                if namespace != INTERFACE_SETTINGS || key != ENABLE_ANIMATIONS {
                    continue;
                }
                ANIMATIONS_DISABLED.store(bool::try_from(value).ok() == Some(false), Ordering::Relaxed);
                if changed.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
    });
}

const INTERFACE_SETTINGS: &str = "org.gnome.desktop.interface";
const ENABLE_ANIMATIONS: &str = "enable-animations";
