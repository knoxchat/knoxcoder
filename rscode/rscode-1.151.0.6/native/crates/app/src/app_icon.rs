//! `window.appIcon`, a RSCode setting: the Dock icon look, its light or dark rendering following the system
//! appearance. Finder and Launchpad keep the bundle's icon; only `NSApplication.applicationIconImage` changes.

#[cfg(target_os = "macos")]
const DEFAULT_LIGHT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/AppIcon-Default.png"));
#[cfg(target_os = "macos")]
const DEFAULT_DARK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/AppIcon-Dark.png"));
#[cfg(target_os = "macos")]
pub const BARS_LIGHT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/AppIconBars-Default.png"));
#[cfg(target_os = "macos")]
pub const BARS_DARK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/AppIconBars-Dark.png"));
#[cfg(target_os = "macos")]
pub const BARS_CREAM_LIGHT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/AppIconBarsCream-Default.png"));
#[cfg(target_os = "macos")]
pub const BARS_CREAM_DARK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/AppIconBarsCream-Dark.png"));

/// The PNG the Dock shows for the setting's `look`; `None` is the bundle's own icon (its Assets.car follows the
/// appearance itself), which a run outside RSCode.app does not have.
#[cfg(target_os = "macos")]
pub fn image(look: &str, dark: bool, bundled: bool) -> Option<&'static [u8]> {
    match (look, dark) {
        ("bars", false) => Some(BARS_LIGHT),
        ("bars", true) => Some(BARS_DARK),
        ("barsCream", false) => Some(BARS_CREAM_LIGHT),
        ("barsCream", true) => Some(BARS_CREAM_DARK),
        _ if bundled => None,
        (_, false) => Some(DEFAULT_LIGHT),
        (_, true) => Some(DEFAULT_DARK),
    }
}

/// Linux and Windows have no Dock: the window icon is `window_icon` (X11) or the desktop file's, and the executable's on Windows.
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub fn image(_look: &str, _dark: bool, _bundled: bool) -> Option<&'static [u8]> {
    None
}

/// The product logo of the update tooltip, VS Code's branded code-icon.svg (updateTooltip.css `.product-logo`): the
/// Dock's icon for `look`.
#[cfg(target_os = "macos")]
pub fn logo(look: &str, dark: bool) -> &'static [u8] {
    image(look, dark, false).expect("a run outside the bundle has a PNG for every look")
}

/// The desktop file's icon, as package-linux installs it.
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub fn logo(_look: &str, _dark: bool) -> &'static [u8] {
    include_bytes!("../../../../port/AppIcon.png")
}

/// Side in px of the X11 windows' `_NET_WM_ICON`. 256 covers a taskbar button and its window thumbnail at 200 % (WSLg
/// sends the largest icon of the property to Windows) for a 256 KiB property instead of the 1 MiB of the 512 px file.
pub const WINDOW_ICON_SIZE: u32 = 256;

/// The windows' icon (gpui `WindowOptions::icon`, which its X11 backend writes as `_NET_WM_ICON` before mapping):
/// the desktop file's picture, `port/AppIcon.png`, at `WINDOW_ICON_SIZE`. A window without that property has no icon
/// of its own wherever no desktop file is found for its WM_CLASS: an unpacked archive installs none, and WSLg's
/// compositor (weston-mirror rdprail-shell) only reads `/usr/share/applications` and friends, keyed by the desktop
/// file name's last dot component (`rscode`), which `com.rokartur.rscode` never matches, so it shows WSL's Tux.
/// A Wayland window carries no such icon: there `window_app_id` names the desktop file WSLg finds.
#[cfg(target_os = "linux")]
pub fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    static ICON: std::sync::OnceLock<std::sync::Arc<image::RgbaImage>> = std::sync::OnceLock::new();
    Some(ICON.get_or_init(|| std::sync::Arc::new(window_icon_image(logo("default", false)))).clone())
}

/// macOS takes the bundle's (or the Dock's) icon and Windows the executable's icon resource.
#[cfg(not(target_os = "linux"))]
pub fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    None
}

/// Where WSL mounts WSLg's files (its compositor's sockets, `weston.log`) in every distro.
#[cfg(target_os = "linux")]
const WSLG_DIR: &str = "/mnt/wslg";

/// The windows' app id (gpui `WindowOptions::app_id`: the X11 WM_CLASS, the Wayland `xdg_toplevel` app id): the
/// desktop file's name, `linuxDesktopName`. On Wayland under WSLg the icon has no other way to the Windows taskbar:
/// WSLg's weston takes no icon from a Wayland window (only XWayland's `_NET_WM_ICON`) and looks the app id up in its
/// table of desktop files, whose key is the file name's last dot component (`rscode` for `com.rokartur.rscode.desktop`,
/// rdprail-shell `app_list_key_from_file`), compared with the whole app id. So there the app id is that last component.
/// macOS and Windows ignore the app id.
pub fn window_app_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    let wslg_wayland = crate::guess_compositor() == "Wayland" && std::path::Path::new(WSLG_DIR).is_dir();
    #[cfg(not(target_os = "linux"))]
    let wslg_wayland = false;
    app_id(crate::product::linux_desktop_name(), wslg_wayland)
}

/// `desktop_name`, or on WSLg's Wayland the key WSLg gives its desktop file: the part after the last dot, unless the
/// dot is the first or the last character (weston keeps the whole name then).
fn app_id(desktop_name: Option<String>, wslg_wayland: bool) -> Option<String> {
    let name = desktop_name?;
    match name.rsplit_once('.') {
        Some((head, last)) if wslg_wayland && !head.is_empty() && !last.is_empty() => Some(last.to_owned()),
        _ => Some(name),
    }
}

/// `png` as 8-bit RGBA scaled to `WINDOW_ICON_SIZE` square.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code, reason = "only Linux windows carry the icon"))]
fn window_icon_image(png: &[u8]) -> image::RgbaImage {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).expect("port/AppIcon.png is a PNG").to_rgba8();
    image::imageops::resize(&image, WINDOW_ICON_SIZE, WINDOW_ICON_SIZE, image::imageops::FilterType::Lanczos3)
}

/// Sets the Dock icon; `None` restores the bundle's.
#[cfg(all(not(test), target_os = "macos"))]
pub fn set(image: Option<&[u8]>) {
    use objc2::AllocAnyThread;
    let mtm = objc2::MainThreadMarker::new().expect("the Dock icon is set on the main thread");
    let image = image.map(|png| {
        let data = objc2_foundation::NSData::with_bytes(png);
        objc2_app_kit::NSImage::initWithData(objc2_app_kit::NSImage::alloc(), &data).expect("build.rs renders readable PNGs")
    });
    // SAFETY: on the main thread, with a valid image or nil.
    unsafe { objc2_app_kit::NSApplication::sharedApplication(mtm).setApplicationIconImage(image.as_deref()) };
}

/// Tests run off the main thread without an NSApplication; the workbench's `app_icon` records the swap.
#[cfg(any(test, target_os = "linux", target_os = "windows"))]
pub fn set(_image: Option<&[u8]>) {}

#[cfg(test)]
mod tests;
