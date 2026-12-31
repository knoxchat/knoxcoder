//! request.rs on Windows: `send` is linux.rs's curl (the curl.exe Windows 10 1803 and later ship in System32) with
//! the proxy Chromium's ProxyConfigServiceWin would pick: the session proxy, else the IE settings of WinHTTP.

use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{GetLastError, GlobalFree};
use windows_sys::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_LOGIN_FAILURE, WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_AUTO_DETECT_TYPE_DHCP, WINHTTP_AUTO_DETECT_TYPE_DNS_A, WINHTTP_AUTOPROXY_AUTO_DETECT,
    WINHTTP_AUTOPROXY_CONFIG_URL, WINHTTP_AUTOPROXY_OPTIONS, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO, WinHttpGetIEProxyConfigForCurrentUser,
    WinHttpGetProxyForUrl, WinHttpOpen,
};
use windows_sys::core::PWSTR;

use super::proxy_rules::{curl_proxy, pac_for_list, pac_for_rules};
use super::{Request, Response, SessionProxy};

// shortcut: curl takes one proxy, so the first of the list is used without Chromium's fallback to the next on a
// connection failure; send through WinHTTP when a proxy list with fallbacks is needed.
pub(super) fn send(options: &Request, proxy: Option<&SessionProxy>, proxy_authorization: Option<&str>) -> anyhow::Result<Response> {
    let resolved = resolve_proxy_with(options.url, proxy).unwrap_or_default();
    let rules = curl_proxy(resolved.split(';').next().unwrap_or_default());
    super::linux::send(options, Some(&SessionProxy { rules, bypass_rules: String::new() }), proxy_authorization)
}

/// ProxyConfigServiceWin `SetFromIEConfig`: auto-detect and the PAC URL first; when they give nothing, the manual
/// proxy and its bypass list.
pub(super) fn resolve_proxy_with(url: &str, proxy: Option<&SessionProxy>) -> Option<String> {
    if let Some(proxy) = proxy {
        return Some(pac_for_rules(url, &proxy.rules, &proxy.bypass_rules));
    }
    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: WinHTTP fills the struct; each string it allocates is taken and freed once below.
    let read = unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) } != 0;
    let (auto_detect, pac_url, manual, bypass) = if read {
        // SAFETY: as above.
        unsafe { (config.fAutoDetect != 0, take_wide(config.lpszAutoConfigUrl), take_wide(config.lpszProxy), take_wide(config.lpszProxyBypass)) }
    } else {
        (false, None, None, None)
    };
    if (auto_detect || pac_url.is_some())
        && let Some(list) = automatic_proxy(url, auto_detect, pac_url.as_deref())
    {
        return Some(list);
    }
    Some(pac_for_rules(url, manual.as_deref().unwrap_or_default(), bypass.as_deref().unwrap_or_default()))
}

/// WPAD and the PAC script through `WinHttpGetProxyForUrl`, on one session so WinHTTP keeps the script cached.
fn automatic_proxy(url: &str, auto_detect: bool, pac_url: Option<&str>) -> Option<String> {
    static SESSION: OnceLock<usize> = OnceLock::new();
    let agent = wide("KnoxCoder");
    // SAFETY: a session without a proxy of its own; the handle lives for the process.
    let session = *SESSION.get_or_init(|| unsafe { WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0) } as usize);
    if session == 0 {
        return None;
    }
    let pac_url = pac_url.map(wide);
    let mut options = WINHTTP_AUTOPROXY_OPTIONS::default();
    if auto_detect {
        options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    if let Some(pac_url) = &pac_url {
        options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = pac_url.as_ptr();
    }
    let url = wide(url);
    let mut info = WINHTTP_PROXY_INFO::default();
    // SAFETY: the strings outlive the call; WinHTTP allocates the info strings, freed by take_wide.
    let mut found = unsafe { WinHttpGetProxyForUrl(session as *mut _, url.as_ptr(), &mut options, &mut info) } != 0;
    // Chromium's proxy_resolver_winhttp.cc: the logon credentials go to the PAC server only after it asked for them.
    // SAFETY: as above.
    if !found && unsafe { GetLastError() } == ERROR_WINHTTP_LOGIN_FAILURE {
        options.fAutoLogonIfChallenged = 1;
        // SAFETY: as above.
        found = unsafe { WinHttpGetProxyForUrl(session as *mut _, url.as_ptr(), &mut options, &mut info) } != 0;
    }
    if !found {
        return None;
    }
    // SAFETY: as above.
    let (list, _) = unsafe { (take_wide(info.lpszProxy), take_wide(info.lpszProxyBypass)) };
    match info.dwAccessType {
        WINHTTP_ACCESS_TYPE_NAMED_PROXY => Some(pac_for_list(list.as_deref().unwrap_or_default())),
        _ => Some("DIRECT".to_owned()),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// A NUL-terminated string WinHTTP allocated with GlobalAlloc, read and freed.
unsafe fn take_wide(text: PWSTR) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: WinHTTP's strings end with NUL.
    let value = unsafe {
        let length = (0..).take_while(|&index| *text.add(index) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
    };
    // SAFETY: allocated by WinHTTP with GlobalAlloc, freed once.
    unsafe { GlobalFree(text.cast()) };
    Some(value)
}

// shortcut: no SSPI binding, so proxies that need Kerberos fail; call InitializeSecurityContextW as macos.rs calls GSS.
pub(super) fn lookup_kerberos_authorization(_spn: &str) -> anyhow::Result<String> {
    anyhow::bail!("Kerberos is not available on Windows")
}

#[cfg(test)]
mod tests {
    use super::super::tests::serve_once;
    use super::*;

    /// ProxyConfigServiceWin's PAC URL: WinHTTP fetches and runs the script, and the request goes through the proxy
    /// it picks for the URL's host.
    #[test]
    fn a_request_goes_through_the_proxy_of_a_pac_script() {
        let (proxy_url, proxy) = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        let address = proxy_url.trim_start_matches("http://").trim_end_matches("/path").to_owned();
        let script = format!("function FindProxyForURL(url, host) {{ return host == 'example.invalid' ? 'PROXY {address}' : 'DIRECT'; }}");
        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\n\r\n{script}", script.len());
        let (pac_url, pac) = serve_once(Box::leak(reply.into_boxed_str()));

        let list = automatic_proxy("http://example.invalid/path", false, Some(&pac_url)).unwrap();
        assert_eq!(list, format!("PROXY {address}"));
        assert!(pac.join().unwrap().starts_with("GET /path"));
        let response = super::super::linux::send(&Request::get("http://example.invalid/path"), Some(&SessionProxy { rules: curl_proxy(&list), bypass_rules: String::new() }), None).unwrap();
        assert_eq!(response.as_text().unwrap().as_deref(), Some("ok"));
        assert!(proxy.join().unwrap().starts_with("GET http://example.invalid/path"));
    }
}
