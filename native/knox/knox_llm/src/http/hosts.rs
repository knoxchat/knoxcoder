// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox hosts. knox.chat and knoxstudio.ai joined knoxos.com on 2027-01-01: the API moved to api.knoxos.com with the
//! same paths and the same `sk-` keys.

pub use knox_util::hosts::is_knox_url;
use url::Url;

/// Origin of the Knox models API.
pub const KNOX_API_ORIGIN: &str = "https://api.knoxos.com";

const KNOX_API_HOSTNAME: &str = "api.knoxos.com";
const LEGACY_KNOX_API_HOSTNAMES: [&str; 2] = ["api.knoxstudio.ai", "api.knox.chat"];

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
