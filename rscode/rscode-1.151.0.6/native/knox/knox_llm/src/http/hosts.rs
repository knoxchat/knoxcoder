// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox hosts. knox.chat and knoxstudio.ai joined knoxos.com on 2027-01-01: the API moved to api.knoxos.com with the
//! same paths and the same `sk-` keys.

use url::Url;

/// Origin of the Knox models API.
pub const KNOX_API_ORIGIN: &str = "https://api.knoxos.com";

const KNOX_API_HOSTNAME: &str = "api.knoxos.com";
const LEGACY_KNOX_API_HOSTNAMES: [&str; 2] = ["api.knoxstudio.ai", "api.knox.chat"];
const KNOX_DOMAINS: [&str; 3] = ["knoxos.com", "knoxstudio.ai", "knox.chat"];

/// Whether a hostname belongs to Knox, under the current or a former domain.
pub fn is_knox_hostname(hostname: &str) -> bool {
    let host = hostname.to_ascii_lowercase();
    KNOX_DOMAINS.iter().any(|domain| host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
}

/// Whether a URL points at a Knox host, under the current or a former domain.
pub fn is_knox_url(raw: &str) -> bool {
    Url::parse(raw).ok().and_then(|url| url.host_str().map(is_knox_hostname)).unwrap_or(false)
}

/// Moves an API base saved for a former Knox API host to api.knoxos.com and keeps its path. Any other value, also one
/// that is no URL, is returned as is.
pub fn migrate_legacy_knox_api_base(raw: &str) -> String {
    let migrated = || {
        let mut url = Url::parse(raw).ok()?;
        if !LEGACY_KNOX_API_HOSTNAMES.contains(&url.host_str()?) {
            return None;
        }
        url.set_scheme("https").ok()?;
        url.set_host(Some(KNOX_API_HOSTNAME)).ok()?;
        url.set_port(None).ok()?;
        Some(url.to_string())
    };
    migrated().unwrap_or_else(|| raw.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knox_hosts_are_the_current_and_former_domains_and_nothing_that_only_resembles_them() {
        for (host, knox) in [
            ("knoxos.com", true),
            ("api.knoxos.com", true),
            ("API.KnoxStudio.ai", true),
            ("knox.chat", true),
            ("api.knox.chat", true),
            ("notknoxos.com", false),
            ("knoxos.com.example.org", false),
            ("openrouter.ai", false),
        ] {
            assert_eq!(is_knox_hostname(host), knox, "{host}");
        }
        for (url, knox) in
            [("https://api.knoxos.com/v1/", true), ("https://api.knoxstudio.ai", true), ("http://localhost:4000", false), ("not a url", false), ("", false)]
        {
            assert_eq!(is_knox_url(url), knox, "{url}");
        }
    }

    #[test]
    fn a_former_api_host_moves_with_its_path_and_every_other_base_stays() {
        for (from, to) in [
            ("https://api.knoxstudio.ai/v1/", "https://api.knoxos.com/v1/"),
            ("https://api.knox.chat/v1", "https://api.knoxos.com/v1"),
            ("http://api.knox.chat", "https://api.knoxos.com/"),
            ("http://api.knox.chat:8080/v1", "https://api.knoxos.com/v1"),
            ("https://api.knoxos.com/v1/", "https://api.knoxos.com/v1/"),
            ("https://knoxstudio.ai/keys", "https://knoxstudio.ai/keys"),
            ("http://localhost:4000/v1/", "http://localhost:4000/v1/"),
            ("https://openrouter.ai/api/v1/", "https://openrouter.ai/api/v1/"),
            ("not a url", "not a url"),
        ] {
            assert_eq!(migrate_legacy_knox_api_base(from), to);
        }
    }
}
