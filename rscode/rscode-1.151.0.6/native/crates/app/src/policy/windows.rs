//! @vscode/policy-watcher on Windows: a policy is a value under `Software\Policies\Microsoft\<win32RegValueName>`,
//! `HKLM` before `HKCU` (group policy writes both), read as its definition type: a string, a DWORD or QWORD number, a
//! DWORD boolean. The port's registry value name is its `nameShort`, as code.iss names it.

use serde_json::Value;
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, RegNotifyChangeKeyValue, RegOpenKeyExW};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForMultipleObjects};

use super::Kind;

/// The key whose subtree `watch_policy_changes` watches under both roots: the product's key may not exist yet.
pub const WATCHED_PATH: &str = r"Software\Policies";

pub(super) fn read_policy(name: &str, kind: Kind) -> Option<Value> {
    let path = format!(r"{WATCHED_PATH}\Microsoft\{}", crate::product::name_short());
    for root in [LOCAL_MACHINE, CURRENT_USER] {
        let Ok(key) = root.open(&path) else { continue };
        let value = match kind {
            Kind::String => key.get_string(name).ok().map(Value::from),
            Kind::Number => key.get_u64(name).ok().map(Value::from),
            Kind::Boolean => key.get_u32(name).ok().map(|value| Value::from(value != 0)),
        };
        if value.is_some() {
            return value;
        }
    }
    None
}

/// `RegNotifyChangeKeyValue` on `path` in `HKLM` and `HKCU` on a thread of its own, re-armed after each change;
/// `on_change` runs on that thread. The thread lives as long as the process.
pub fn watch_policy_changes(path: &str, on_change: impl Fn() + Send + 'static) {
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    std::thread::spawn(move || {
        let mut watched: Vec<(HKEY, HANDLE)> = Vec::new();
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            let mut key: HKEY = std::ptr::null_mut();
            // SAFETY: `path` is NUL-terminated and `key` a local the call fills; the key and event are never closed,
            // the thread watches them until the process ends.
            unsafe {
                if RegOpenKeyExW(root, path.as_ptr(), 0, KEY_NOTIFY, &mut key) == 0 {
                    watched.push((key, CreateEventW(std::ptr::null(), 0, 0, std::ptr::null())));
                }
            }
        }
        let arm = |(key, event): (HKEY, HANDLE)| {
            // SAFETY: the key and the event are the open ones above.
            unsafe { RegNotifyChangeKeyValue(key, 1, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, event, 1) };
        };
        watched.iter().copied().for_each(arm);
        let events: Vec<HANDLE> = watched.iter().map(|(_, event)| *event).collect();
        while !events.is_empty() {
            // SAFETY: `events` holds the open event handles, alive for the call.
            let signaled = unsafe { WaitForMultipleObjects(events.len() as u32, events.as_ptr(), 0, INFINITE) } as usize;
            let Some(&fired) = watched.get(signaled) else { return };
            arm(fired);
            on_change();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A user policy under the product's key reads as its definition type; a missing one reads as none.
    #[test]
    fn user_policies_read_as_their_definition_type() {
        let path = format!(r"{WATCHED_PATH}\Microsoft\{}", crate::product::name_short());
        let key = CURRENT_USER.create(&path).unwrap();
        key.set_string("PortTestString", "managed").unwrap();
        key.set_u32("PortTestFlag", 1).unwrap();
        let read = (read_policy("PortTestString", Kind::String), read_policy("PortTestFlag", Kind::Boolean), read_policy("PortTestFlag", Kind::Number), read_policy("PortTestMissing", Kind::String));
        key.remove_value("PortTestString").unwrap();
        key.remove_value("PortTestFlag").unwrap();
        assert_eq!(read, (Some(Value::from("managed")), Some(Value::from(true)), Some(Value::from(1)), None));
    }
}
