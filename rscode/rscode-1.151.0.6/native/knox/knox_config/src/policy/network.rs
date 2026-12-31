// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What `builtin_fetch_url` may reach (`core/tools/networkPolicy.ts`). `KNOX_NETWORK_MODE` and `KNOX_NETWORK_ALLOWLIST`
//! win over the settings `knoxchat.networkMode` and `knoxchat.networkAllowlist`.

use knox_types::IdeSettings;
use knox_util::js;
use std::env;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetworkMode {
    /// Every public host; private addresses are blocked elsewhere.
    #[default]
    Allow,
    Deny,
    Allowlist,
}

impl NetworkMode {
    pub fn parse(mode: &str) -> Option<Self> {
        match mode {
            "allow" => Some(Self::Allow),
            "deny" => Some(Self::Deny),
            "allowlist" => Some(Self::Allowlist),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkPolicy {
    pub mode: NetworkMode,
    pub allowlist: Vec<String>,
}

fn hosts<'a>(raw: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    raw.into_iter().map(|host| js::trim(host).to_lowercase()).filter(|host| !host.is_empty()).collect()
}

/// `resolveNetworkPolicy` after `applyNetworkSettings`.
pub fn resolve(settings: &IdeSettings) -> NetworkPolicy {
    resolve_with(env::var("KNOX_NETWORK_MODE").ok().as_deref(), env::var("KNOX_NETWORK_ALLOWLIST").ok().as_deref(), settings)
}

fn resolve_with(env_mode: Option<&str>, env_list: Option<&str>, settings: &IdeSettings) -> NetworkPolicy {
    let mode = env_mode.and_then(|mode| NetworkMode::parse(js::trim(mode))).or_else(|| NetworkMode::parse(settings.network_mode.as_deref()?));
    let allowlist = match env_list {
        Some(list) => hosts(list.split(|c| c == ',' || js::is_space(c))),
        None => hosts(settings.network_allowlist.iter().flatten().map(String::as_str)),
    };
    NetworkPolicy { mode: mode.unwrap_or_default(), allowlist }
}

impl NetworkPolicy {
    pub fn allows(&self, hostname: &str) -> bool {
        match self.mode {
            NetworkMode::Allow => true,
            NetworkMode::Deny => false,
            NetworkMode::Allowlist => {
                let host = js::trim(hostname).to_lowercase();
                let host = host.strip_suffix('.').unwrap_or(&host);
                !host.is_empty() && self.allowlist.iter().any(|pattern| host_matches(host, pattern))
            }
        }
    }

    /// `fetchUrlDeniedMessage`.
    pub fn denied_message(&self, host: &str) -> String {
        if self.mode == NetworkMode::Deny {
            format!("Network is off (knoxchat.networkMode=deny). Blocked fetch of {host}.")
        } else {
            format!("Host {host} is not on knoxchat.networkAllowlist.")
        }
    }
}

/// `*.example.com` is the domain and everything below it.
fn host_matches(host: &str, pattern: &str) -> bool {
    match pattern.strip_prefix("*.") {
        Some(domain) => host.strip_suffix(domain).is_some_and(|below| below.is_empty() || below.ends_with('.')),
        None => host == pattern,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(mode: &str, allowlist: &[&str]) -> IdeSettings {
        IdeSettings { network_mode: Some(mode.into()), network_allowlist: Some(allowlist.iter().map(ToString::to_string).collect()), ..Default::default() }
    }

    #[test]
    fn modes() {
        assert!(resolve_with(None, None, &settings("allow", &[])).allows("example.com"));
        assert!(resolve_with(None, None, &IdeSettings::default()).allows("example.com"));
        let deny = resolve_with(None, None, &settings("deny", &[]));
        assert!(!deny.allows("example.com") && deny.denied_message("example.com").contains("Network is off"));
    }

    #[test]
    fn an_allowlist_has_hosts_and_domains() {
        let policy = resolve_with(None, None, &settings("allowlist", &["api.github.com", " *.KnoxOS.com "]));
        for (host, allowed) in [
            ("api.github.com", true),
            ("API.github.com.", true),
            ("foo.knoxos.com", true),
            ("knoxos.com", true),
            ("evilknoxos.com", false),
            ("evil.com", false),
            ("", false),
        ] {
            assert_eq!(policy.allows(host), allowed, "{host}");
        }
    }

    #[test]
    fn the_environment_wins() {
        assert_eq!(resolve_with(Some("deny"), None, &settings("allow", &[])).mode, NetworkMode::Deny);
        let policy = resolve_with(Some("allowlist"), Some("docs.example.com, api.test"), &settings("allow", &["nope.com"]));
        assert_eq!(policy.allowlist, ["docs.example.com", "api.test"]);
        assert!(policy.allows("docs.example.com") && !policy.allows("nope.com"));
        assert_eq!(resolve_with(Some("other"), None, &settings("deny", &[])).mode, NetworkMode::Deny);
    }
}
