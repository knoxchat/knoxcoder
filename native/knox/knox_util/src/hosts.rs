// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's hosts, and which of the public lists of models tell something about a configured model. Nobody is asked for a list that is of no
//! use to the user.

use knox_types::ModelDescription;
use url::Url;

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

/// Whether the model runs at Knox Chat (`shouldEnrichFromKnoxChatApi`).
pub fn is_of_knox(model: &ModelDescription) -> bool {
    model.provider == "knoxchat" || model.api_base.as_deref().is_some_and(is_knox_url)
}

/// Whether the model runs at OpenRouter (`shouldEnrichFromOpenRouterApi`).
pub fn is_of_openrouter(model: &ModelDescription) -> bool {
    model.provider == "openrouter" || model.api_base.as_deref().is_some_and(|base| base.to_lowercase().contains("openrouter.ai"))
}

/// Whether a model of another service, or of a server on this computer, is named as in both lists, `vendor/name`. They may know what it can do:
/// the efforts of `openai/gpt-oss-20b` in LM Studio come from there.
pub fn is_named_as_in_lists(model: &ModelDescription) -> bool {
    model.model.contains('/') && !is_of_knox(model) && !is_of_openrouter(model)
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
    fn a_list_counts_for_the_models_that_it_may_know() {
        let uses = |provider: &str, base: Option<&str>, id: &str| {
            let model = ModelDescription { provider: provider.into(), model: id.into(), api_base: base.map(Into::into), ..Default::default() };
            (is_of_knox(&model), is_of_openrouter(&model), is_named_as_in_lists(&model))
        };
        let (knox, openrouter, by_name, none) = ((true, false, false), (false, true, false), (false, false, true), (false, false, false));
        for (provider, base, id, expected) in [
            ("knoxchat", None, "openai/gpt-6-luna", knox),
            ("openai", Some("https://api.knoxos.com/v1/"), "openai/gpt-6-luna", knox),
            ("openrouter", None, "openai/gpt-6-luna", openrouter),
            ("openai", Some("https://openrouter.ai/api/v1/"), "openai/gpt-6-luna", openrouter),
            ("openai", Some("https://gateway.example/v1/"), "openai/gpt-6-luna", by_name),
            ("openai", Some("https://api.openai.com/v1/"), "gpt-6-luna", none),
            ("anthropic", None, "claude-sonnet-5-5", none),
            ("openai", Some("http://localhost:1234/v1/"), "openai/gpt-oss-20b", by_name),
            ("openai", Some("http://localhost:1234/v1/"), "gpt-oss-20b", none),
            ("ollama", None, "gpt-oss:20b", none),
        ] {
            assert_eq!(uses(provider, base, id), expected, "{provider} {base:?} {id}");
        }
    }
}
