// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! API keys of the signed-in accounts, in memory only: models get them without a key in `config.yaml`
//! (`core/auth/*/session.ts`).

use knox_util::js;
use std::sync::{Arc, PoisonError, RwLock};

/// One account's key. Clones share it.
#[derive(Clone, Default)]
pub struct SessionKey(Arc<RwLock<Option<String>>>);

impl SessionKey {
    pub fn get(&self) -> Option<String> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set(&self, key: Option<&str>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = key.and_then(filled).map(str::to_string);
    }
}

fn filled(key: &str) -> Option<&str> {
    Some(js::trim(key)).filter(|key| !key.is_empty())
}

/// The keys of both accounts. Clones share them.
#[derive(Clone, Default)]
pub struct SessionKeys {
    pub knoxchat: SessionKey,
    pub openrouter: SessionKey,
}

impl SessionKeys {
    /// `resolveProviderApiKey`: a key of the config wins over the one of the signed-in account.
    pub fn resolve(&self, provider: &str, explicit: Option<&str>) -> Option<String> {
        explicit.and_then(filled).map(str::to_string).or_else(|| match provider {
            "knoxchat" => self.knoxchat.get(),
            "openrouter" => self.openrouter.get(),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_key_wins_and_accounts_do_not_mix() {
        let keys = SessionKeys::default();
        keys.knoxchat.set(Some(" sk-knox "));
        keys.openrouter.set(Some("sk-or"));
        assert_eq!(keys.resolve("knoxchat", None).as_deref(), Some("sk-knox"));
        assert_eq!(keys.resolve("openrouter", Some("  ")).as_deref(), Some("sk-or"));
        assert_eq!(keys.resolve("openrouter", Some("own ")).as_deref(), Some("own"));
        assert_eq!(keys.resolve("openai", None), None);
        keys.knoxchat.set(Some(" "));
        assert_eq!(keys.resolve("knoxchat", None), None);
    }
}
