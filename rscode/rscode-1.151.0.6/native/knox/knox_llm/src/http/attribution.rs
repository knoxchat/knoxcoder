// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! OpenRouter app attribution. It goes on every request to openrouter.ai (chat, retries, tool follow-ups); without it
//! OpenRouter shows the app as Unknown. See <https://openrouter.ai/docs/app-attribution>.

use indexmap::IndexMap;
use url::Url;

pub const OPENROUTER_APP_NAME: &str = "KnoxCoder";

/// Public repository URL, sent as `HTTP-Referer` (OpenRouter's app id).
pub const OPENROUTER_APP_URL: &str = "https://github.com/knoxchat/knoxcoder";

const OPENROUTER_HOST: &str = "openrouter.ai";

/// The documented names only: `Referer` is a forbidden header of Fetch, which is why OpenRouter asks for `HTTP-Referer`.
pub const OPENROUTER_ATTRIBUTION: [(&str, &str); 3] =
    [("HTTP-Referer", OPENROUTER_APP_URL), ("X-OpenRouter-Title", OPENROUTER_APP_NAME), ("X-Title", OPENROUTER_APP_NAME)];

pub fn is_openrouter_api_url(url: &Url) -> bool {
    url.host_str().is_some_and(|host| host.strip_suffix(OPENROUTER_HOST).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
}

/// Puts the documented attribution on a request to OpenRouter, in place of any other spelling of it.
pub fn apply_openrouter_attribution(url: &Url, headers: &mut IndexMap<String, String>) {
    if !is_openrouter_api_url(url) {
        return;
    }
    headers.retain(|name, _| !["http-referer", "referer", "x-openrouter-title", "x-title"].contains(&name.to_ascii_lowercase().as_str()));
    headers.extend(OPENROUTER_ATTRIBUTION.map(|(name, value)| (name.to_string(), value.to_string())));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applied(url: &str, headers: &[(&str, &str)]) -> IndexMap<String, String> {
        let mut headers = headers.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
        apply_openrouter_attribution(&Url::parse(url).unwrap(), &mut headers);
        headers
    }

    #[test]
    fn openrouter_hosts() {
        for (url, openrouter) in [
            ("https://openrouter.ai/api/v1/chat/completions", true),
            ("https://openrouter.ai/api/v1/models", true),
            ("https://eu.openrouter.ai/api/v1/models", true),
            ("https://notopenrouter.ai/", false),
            ("https://api.knoxos.com/v1/chat/completions", false),
        ] {
            assert_eq!(is_openrouter_api_url(&Url::parse(url).unwrap()), openrouter, "{url}");
        }
    }

    #[test]
    fn attribution_replaces_other_spellings_on_openrouter() {
        let headers = applied(
            "https://openrouter.ai/api/v1/chat/completions",
            &[("authorization", "Bearer test"), ("http-referer", "x"), ("Referer", "y"), ("x-openrouter-title", "z"), ("x-title", "z")],
        );
        let names: Vec<&str> = headers.keys().map(String::as_str).collect();
        assert_eq!(names, ["authorization", "HTTP-Referer", "X-OpenRouter-Title", "X-Title"]);
        assert_eq!(headers["HTTP-Referer"], OPENROUTER_APP_URL);
        assert_eq!(headers["X-OpenRouter-Title"], OPENROUTER_APP_NAME);
        assert_eq!(headers["authorization"], "Bearer test");
    }

    #[test]
    fn other_hosts_get_no_attribution() {
        let headers = applied("https://api.openai.com/v1/chat/completions", &[("Authorization", "Bearer test")]);
        assert_eq!(headers.len(), 1);
    }
}
