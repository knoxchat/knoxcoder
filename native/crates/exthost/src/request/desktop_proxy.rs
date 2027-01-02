//! The proxy on Linux: the session proxy, which has the proxy variables too, else the one of the desktop, as Chromium's
//! ProxyConfigServiceLinux. Chromium reads the settings of GNOME and KDE and runs their PAC script; here the desktop portal does
//! that for every desktop (`org.freedesktop.portal.ProxyResolver`).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use super::proxy_rules::{curl_proxy, is_local, pac_for_list, pac_for_rules};
use super::{Request, Response, SessionProxy};

/// A request does not wait longer for the portal, which may have to fetch a PAC script.
const LIMIT: Duration = Duration::from_secs(3);
/// How long an answer counts, so that a stream of requests asks once.
const FRESH: Duration = Duration::from_secs(30);

// shortcut: curl takes one proxy, so the first of the list is used, as in windows.rs.
pub(super) fn send(options: &Request, proxy: Option<&SessionProxy>, proxy_authorization: Option<&str>) -> anyhow::Result<Response> {
    let of_desktop = if proxy.is_none() { lookup(options.url) } else { None };
    let of_desktop = of_desktop.map(|list| curl_proxy(list.split(';').next().unwrap_or_default())).filter(|rules| !rules.is_empty());
    let of_desktop = of_desktop.map(|rules| SessionProxy { rules, bypass_rules: String::new() });
    super::linux::send(options, proxy.or(of_desktop.as_ref()), proxy_authorization)
}

pub(super) fn resolve_proxy_with(url: &str, proxy: Option<&SessionProxy>) -> Option<String> {
    Some(match proxy {
        Some(proxy) => pac_for_rules(url, &proxy.rules, &proxy.bypass_rules),
        None => lookup(url).unwrap_or_else(|| "DIRECT".to_owned()),
    })
}

/// What the desktop says, as a PAC result. `None`: the address is on this machine, there is no portal, or it does not answer.
fn lookup(url: &str) -> Option<String> {
    static ANSWERS: Mutex<Option<HashMap<String, (Instant, Option<String>)>>> = Mutex::new(None);
    let site = site(url).filter(|site| !is_local(site))?;
    let answers = || ANSWERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, known)) = answers().as_ref().and_then(|answers| answers.get(&site)).filter(|(time, _)| time.elapsed() < FRESH) {
        return known.clone();
    }
    let (sender, receiver) = mpsc::channel();
    let asked = site.clone();
    std::thread::spawn(move || {
        let answer = zbus::block_on(async { ask(&zbus::Connection::session().await?, &asked).await });
        let _ = sender.send(answer.ok());
    });
    let found = receiver.recv_timeout(LIMIT).ok().flatten();
    let mut answers = answers();
    let answers = answers.get_or_insert_default();
    answers.retain(|_, (time, _)| time.elapsed() < FRESH);
    answers.insert(site, (Instant::now(), found.clone()));
    found
}

/// Scheme and host: the rest of an address is nobody's business, a PAC script's neither.
fn site(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    (!host.is_empty()).then(|| format!("{scheme}://{host}/"))
}

async fn ask(bus: &zbus::Connection, site: &str) -> zbus::Result<String> {
    let portal = zbus::Proxy::new(bus, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.ProxyResolver").await?;
    let proxies: Vec<String> = portal.call("Lookup", &(site,)).await?;
    Ok(pac_for_proxies(&proxies))
}

/// The addresses that GProxyResolver gives: `direct://`, `http://host:port`, `socks5://host:port`. A login in one is left out:
/// the editor asks for it when the proxy does.
fn pac_for_proxies(proxies: &[String]) -> String {
    let without_login = proxies.iter().map(|proxy| match proxy.split_once("://") {
        Some((scheme, address)) => format!("{scheme}://{}", address.rsplit_once('@').map_or(address, |(_, address)| address)),
        None => proxy.clone(),
    });
    pac_for_list(&without_login.collect::<Vec<_>>().join(";"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_proxy_comes_before_the_desktop() {
        let proxy = SessionProxy { rules: "http://proxy.office:3128".into(), bypass_rules: "*.office,<local>".into() };
        let pac = |url: &str| resolve_proxy_with(url, Some(&proxy)).unwrap();
        assert_eq!(pac("https://example.com/a"), "PROXY proxy.office:3128");
        assert_eq!([pac("http://wiki.office/"), pac("http://intranet/"), pac("http://127.0.0.1:8080/")], ["DIRECT", "DIRECT", "DIRECT"]);
    }

    #[test]
    fn a_site_has_no_path_and_no_login() {
        for (url, expected) in [
            ("https://ann:secret@example.com:8443/a?token=1#b", Some("https://example.com:8443/")),
            ("http://[::1]:80", Some("http://[::1]:80/")),
            ("file:///etc/hosts", None),
            ("example.com", None),
        ] {
            assert_eq!(site(url).as_deref(), expected, "{url}");
        }
    }

    #[test]
    fn what_the_portal_says_becomes_a_pac_result() {
        let pac = |proxies: &[&str]| pac_for_proxies(&proxies.iter().map(|proxy| (*proxy).to_owned()).collect::<Vec<_>>());
        assert_eq!(pac(&["direct://"]), "DIRECT");
        assert_eq!(pac(&["http://ann:secret@proxy.office:3128", "socks5://10.0.0.1:1080", "direct://"]), "PROXY proxy.office:3128;SOCKS5 10.0.0.1:1080;DIRECT");
        assert_eq!(pac(&[]), "DIRECT");
    }

    struct Portal;

    #[zbus::interface(name = "org.freedesktop.portal.ProxyResolver")]
    impl Portal {
        fn lookup(&self, uri: &str) -> Vec<String> {
            vec![if uri == "https://example.com/" { "http://proxy.office:3128".into() } else { "direct://".into() }]
        }
    }

    /// Against a portal on a bus of its own; without dbus-daemon it returns early.
    #[test]
    fn the_portal_of_the_desktop_is_asked() {
        use std::io::BufRead as _;
        let Ok(mut daemon) = std::process::Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address=1"]).stdout(std::process::Stdio::piped()).spawn() else { return };
        let mut address = String::new();
        std::io::BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let builder = || zbus::connection::Builder::address(address.trim());
        let said = zbus::block_on(async {
            let _portal = builder().name("org.freedesktop.portal.Desktop").serve_at("/org/freedesktop/portal/desktop", Portal).build().await.unwrap();
            let bus = builder().build().await.unwrap();
            [ask(&bus, "https://example.com/").await.unwrap(), ask(&bus, "https://wiki.office/").await.unwrap()]
        });
        daemon.kill().unwrap();
        assert_eq!(said, ["PROXY proxy.office:3128", "DIRECT"]);
    }
}
