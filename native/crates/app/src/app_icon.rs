//! The app's own picture, `port/AppIcon.png`: the Dock icon of a run outside KnoxCoder.app, the logo the app draws and
//! the X11 windows' icon.

const LOGO: &[u8] = include_bytes!("../../../../port/AppIcon.png");

/// The Dock icon: `None` is the bundle's own icon, which a run outside KnoxCoder.app does not have. Linux and Windows have
/// no Dock.
pub fn image(bundled: bool) -> Option<&'static [u8]> {
    (cfg!(target_os = "macos") && !bundled).then_some(LOGO)
}

/// The product logo, VS Code's branded code-icon.svg (updateTooltip.css `.product-logo`).
pub fn logo() -> &'static [u8] {
    LOGO
}

/// Side in px of the X11 windows' `_NET_WM_ICON`. 256 covers a taskbar button and its window thumbnail at 200 % (WSLg
/// sends the largest icon of the property to Windows) for a 256 KiB property instead of the 1 MiB of the 512 px file.
pub const WINDOW_ICON_SIZE: u32 = 256;

/// The windows' icon (gpui `WindowOptions::icon`, which its X11 backend writes as `_NET_WM_ICON` before mapping):
/// the desktop file's picture, `port/AppIcon.png`, at `WINDOW_ICON_SIZE`. A window without that property has no icon
/// of its own wherever no desktop file is found for its WM_CLASS: an unpacked archive installs none, and WSLg's
/// compositor (weston-mirror rdprail-shell) only reads `/usr/share/applications` and friends, keyed by the desktop
/// file name's last dot component and compared with the whole app id, so it can show WSL's Tux.
/// A Wayland window carries no such icon: there `window_app_id` names the desktop file WSLg finds.
#[cfg(target_os = "linux")]
pub fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    static ICON: std::sync::OnceLock<std::sync::Arc<image::RgbaImage>> = std::sync::OnceLock::new();
    Some(ICON.get_or_init(|| std::sync::Arc::new(window_icon_image(logo()))).clone())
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
/// table of desktop files, whose key is the file name's last dot component (rdprail-shell `app_list_key_from_file`), compared with the whole app id. So there the app id is that last component.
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
        objc2_app_kit::NSImage::initWithData(objc2_app_kit::NSImage::alloc(), &data).expect("port/AppIcon.png is a readable PNG")
    });
    // SAFETY: on the main thread, with a valid image or nil.
    unsafe { objc2_app_kit::NSApplication::sharedApplication(mtm).setApplicationIconImage(image.as_deref()) };
}

/// Tests run off the main thread without an NSApplication; the workbench's `app_icon` records the swap.
#[cfg(any(test, target_os = "linux", target_os = "windows"))]
pub fn set(_image: Option<&[u8]>) {}

#[cfg(test)]
mod tests;
