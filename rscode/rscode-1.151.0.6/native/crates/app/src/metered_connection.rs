//! platform/meteredConnection on macOS, Linux and Windows: whether the OS reports the network path as metered, the native side of
//! meteredConnection.ts `getIsBrowserConnectionMetered`, and the `network.meteredConnection` setting over it.

#[cfg(target_os = "macos")]
use std::ffi::c_void;
#[cfg(target_os = "macos")]
use std::sync::OnceLock;

#[cfg(target_os = "macos")]
use block2::RcBlock;
use futures::channel::mpsc::UnboundedSender;

#[cfg(target_os = "macos")]
#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut c_void;
    fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *const c_void);
    fn nw_path_monitor_set_update_handler(monitor: *mut c_void, handler: &block2::DynBlock<dyn Fn(*mut c_void)>);
    fn nw_path_monitor_start(monitor: *mut c_void);
    fn nw_path_is_expensive(path: *mut c_void) -> bool;
    fn nw_path_is_constrained(path: *mut c_void) -> bool;
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    static _dispatch_main_q: c_void;
}

#[cfg(target_os = "macos")]
static UPDATES: OnceLock<UnboundedSender<bool>> = OnceLock::new();

/// Sends whether the current path is metered, first when the monitor starts, then on every path change.
/// Chromium's `navigator.connection` on macOS reports neither `metered` nor `saveData`; the OS knows a path is
/// metered when it is expensive (cellular, a personal hotspot) or constrained (Low Data Mode).
#[cfg(target_os = "macos")]
pub fn watch(updates: UnboundedSender<bool>) {
    if UPDATES.set(updates).is_err() {
        return;
    }
    let handler = RcBlock::new(|path: *mut c_void| {
        // SAFETY: Network.framework passes the handler a valid nw_path_t for the length of the call.
        let metered = unsafe { nw_path_is_expensive(path) || nw_path_is_constrained(path) };
        if let Some(updates) = UPDATES.get() {
            let _ = updates.unbounded_send(metered);
        }
    });
    // SAFETY: the monitor is created here and never released; the main queue is a static, and the monitor copies the block.
    unsafe {
        let monitor = nw_path_monitor_create();
        nw_path_monitor_set_queue(monitor, &_dispatch_main_q as *const _);
        nw_path_monitor_set_update_handler(monitor, &handler);
        // The monitor runs as long as the app; it is never cancelled or released.
        nw_path_monitor_start(monitor);
    }
}

/// Chromium's `navigator.connection` on Linux reports no metered state either; as on macOS the OS decides:
/// NetworkManager's `Metered` (NMMetered) is `YES` or `GUESS_YES`. Sent first, then on every change.
#[cfg(target_os = "linux")]
pub fn watch(updates: UnboundedSender<bool>) {
    use futures::StreamExt;
    std::thread::spawn(move || {
        zbus::block_on(async {
            let Ok(system) = zbus::Connection::system().await else { return };
            let Ok(manager) = zbus::Proxy::new(&system, "org.freedesktop.NetworkManager", "/org/freedesktop/NetworkManager", "org.freedesktop.NetworkManager").await else { return };
            let is_metered = |metered: u32| matches!(metered, 1 | 3);
            if let Ok(metered) = manager.get_property::<u32>("Metered").await {
                drop(updates.unbounded_send(is_metered(metered)));
            }
            let mut changes = manager.receive_property_changed::<u32>("Metered").await;
            while let Some(change) = changes.next().await {
                let Ok(metered) = change.get().await else { continue };
                if updates.unbounded_send(is_metered(metered)).is_err() {
                    return;
                }
            }
        });
    });
}

/// Chromium on Windows (network_cost_change_notifier_win.cc): `INetworkCostManager`'s machine-wide cost, metered
/// when it is known and not unrestricted. Sent first, then on every `CostChanged`, on an STA thread of its own that
/// lives as long as the app.
#[cfg(target_os = "windows")]
pub fn watch(updates: UnboundedSender<bool>) {
    std::thread::spawn(move || {
        if let Err(error) = cost::watch(updates) {
            eprintln!("[metered] INetworkCostManager: {error}");
        }
    });
}

#[cfg(target_os = "windows")]
mod cost {
    use futures::channel::mpsc::UnboundedSender;
    use windows::Win32::Networking::NetworkListManager::{
        INetworkCostManager, INetworkCostManagerEvents, INetworkCostManagerEvents_Impl, NLM_CONNECTION_COST_UNKNOWN, NLM_CONNECTION_COST_UNRESTRICTED, NLM_SOCKADDR, NetworkListManager,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IConnectionPointContainer};
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG};
    use windows::core::{Interface, implement};

    #[implement(INetworkCostManagerEvents)]
    struct CostEvents(UnboundedSender<bool>);

    impl INetworkCostManagerEvents_Impl for CostEvents_Impl {
        fn CostChanged(&self, cost: u32, _: *const NLM_SOCKADDR) -> windows::core::Result<()> {
            let _ = self.0.unbounded_send(metered(cost));
            Ok(())
        }

        fn DataPlanStatusChanged(&self, _: *const NLM_SOCKADDR) -> windows::core::Result<()> {
            Ok(())
        }
    }

    fn metered(cost: u32) -> bool {
        cost != NLM_CONNECTION_COST_UNKNOWN.0 as u32 && cost & NLM_CONNECTION_COST_UNRESTRICTED.0 as u32 == 0
    }

    pub(super) fn watch(updates: UnboundedSender<bool>) -> windows::core::Result<()> {
        // SAFETY: COM on this thread, which runs the message loop the events arrive through and never returns from it;
        // `cost` is alive for GetCost and a null address asks for the machine-wide cost.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let manager: INetworkCostManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
            let mut cost = 0;
            manager.GetCost(&mut cost, std::ptr::null())?;
            let _ = updates.unbounded_send(metered(cost));
            let point = manager.cast::<IConnectionPointContainer>()?.FindConnectionPoint(&INetworkCostManagerEvents::IID)?;
            let events: INetworkCostManagerEvents = CostEvents(updates).into();
            point.Advise(&events)?;
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }
}

/// `AbstractMeteredConnectionService`: `on` always, `off` never, `auto` (or any other value) the OS state.
pub fn is_metered(setting: Option<&str>, os_metered: bool) -> bool {
    setting == Some("on") || (setting != Some("off") && os_metered)
}

#[cfg(test)]
mod tests {
    use super::is_metered;

    #[test]
    fn the_setting_overrides_the_os() {
        assert!(is_metered(Some("on"), false));
        assert!(!is_metered(Some("off"), true));
        assert!(is_metered(Some("auto"), true));
        assert!(!is_metered(Some("auto"), false));
        assert!(is_metered(None, true));
    }
}
