//! externalTerminalService.ts `getDefaultTerminalForPlatforms`: the runtime defaults of the external terminal
//! settings (`terminal.external.windowsExec`, `terminal.external.osxExec` and `terminal.external.linuxExec`).

use std::path::Path;

/// `externalTerminal.ts` `DEFAULT_TERMINAL_OSX`.
pub const DEFAULT_TERMINAL_OSX: &str = "Terminal.app";

/// `WindowsExternalTerminalService.getDefaultTerminalWindows`.
pub fn default_windows_terminal() -> String {
    let windir = std::env::var("windir").ok().filter(|windir| !windir.is_empty()).unwrap_or_else(|| r"C:\Windows".to_owned());
    let folder = if std::env::var_os("PROCESSOR_ARCHITEW6432").is_some() { "Sysnative" } else { "System32" };
    format!(r"{windir}\{folder}\cmd.exe")
}

/// `LinuxExternalTerminalService.getDefaultTerminalLinuxReady`: `xterm` off Linux; on Linux, Debian's
/// `x-terminal-emulator`, then the desktop session's terminal, then `$COLORTERM`, `$TERM` and `xterm`.
pub fn default_linux_terminal() -> String {
    if !cfg!(target_os = "linux") {
        return "xterm".to_owned();
    }
    // The settings registry is built before the UI and before the login shell updates the
    // environment. The launcher must see the same default as the Settings editor.
    static DEFAULT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        default_linux_terminal_for(
            Path::new("/etc/debian_version").exists(),
            non_empty_env("DESKTOP_SESSION").as_deref(),
            non_empty_env("COLORTERM").as_deref(),
            non_empty_env("TERM").as_deref(),
        )
    });
    DEFAULT.clone()
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// The choice of `getDefaultTerminalLinuxReady` after its `/etc/debian_version` check.
fn default_linux_terminal_for(is_debian: bool, desktop_session: Option<&str>, colorterm: Option<&str>, term: Option<&str>) -> String {
    if is_debian {
        "x-terminal-emulator".to_owned()
    } else if matches!(desktop_session, Some("gnome" | "gnome-classic")) {
        "gnome-terminal".to_owned()
    } else if desktop_session == Some("kde-plasma") {
        "konsole".to_owned()
    } else if let Some(colorterm) = colorterm.filter(|value| !value.is_empty()) {
        colorterm.to_owned()
    } else if let Some(term) = term.filter(|value| !value.is_empty()) {
        term.to_owned()
    } else {
        "xterm".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_debian_default_terminal_is_x_terminal_emulator() {
        assert_eq!(default_linux_terminal_for(true, Some("gnome"), Some("truecolor"), Some("xterm-256color")), "x-terminal-emulator");
    }

    #[test]
    fn the_linux_default_terminal_follows_the_desktop_session_and_environment() {
        assert_eq!(default_linux_terminal_for(false, Some("gnome"), None, None), "gnome-terminal");
        assert_eq!(default_linux_terminal_for(false, Some("gnome-classic"), None, None), "gnome-terminal");
        assert_eq!(default_linux_terminal_for(false, Some("kde-plasma"), None, None), "konsole");
        assert_eq!(default_linux_terminal_for(false, Some("xfce"), Some("truecolor"), Some("xterm-256color")), "truecolor");
        assert_eq!(default_linux_terminal_for(false, Some("xfce"), None, Some("xterm-256color")), "xterm-256color");
        assert_eq!(default_linux_terminal_for(false, None, None, None), "xterm");
    }

    #[test]
    fn the_external_terminal_settings_match_the_runtime_defaults() {
        let registry = crate::registry::Registry::with_extensions(&[]);
        for (key, expected) in [
            ("terminal.external.linuxExec", default_linux_terminal()),
            ("terminal.external.windowsExec", default_windows_terminal()),
            ("terminal.external.osxExec", DEFAULT_TERMINAL_OSX.to_owned()),
        ] {
            let property = registry.property(key).unwrap();
            assert_eq!(property.default, expected, "{key}");
            assert_eq!(property.schema["default"], expected, "{key}");
        }
    }
}
