// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Sign-in state of KnoxChat and OpenRouter (`protocol/knoxOAuth.ts`, `protocol/openrouterOAuth.ts`).

use crate::checkpoint::data;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthErrorKind {
    Denied,
    StateMismatch,
    PortInUse,
    Timeout,
    Cancelled,
    BindFailed,
    OpenBrowser,
    Offline,
    Tls,
    Exchange,
    /// OpenRouter only.
    Expired,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthState {
    #[default]
    Idle,
    OpeningBrowser,
    WaitingForConsent,
    Exchanging,
    Success,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthPane {
    InProgress,
    Connected,
    Disconnected,
}

impl OAuthState {
    pub fn in_progress(self) -> bool {
        matches!(self, Self::OpeningBrowser | Self::WaitingForConsent | Self::Exchanging)
    }

    /// `knoxOAuthAccountPane`.
    pub fn pane(self, has_account: bool) -> OAuthPane {
        match (self.in_progress(), has_account) {
            (true, _) => OAuthPane::InProgress,
            (false, true) => OAuthPane::Connected,
            (false, false) => OAuthPane::Disconnected,
        }
    }
}

data! {
    pub struct KnoxAccount { pub user_id: i64, pub username: String, pub token_id: i64, pub connected_at: i64 }

    pub struct OpenRouterAccount {
        pub label: String,
        pub creator_user_id: Option<String>,
        pub key_hash: Option<String>,
        pub connected_at: i64,
    }
}

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OAuthStatus<A> {
    pub state: OAuthState,
    pub error: Option<OAuthErrorKind>,
    pub account: Option<A>,
}

pub type KnoxOAuthStatus = OAuthStatus<KnoxAccount>;
pub type OpenRouterOAuthStatus = OAuthStatus<OpenRouterAccount>;

impl<A> OAuthStatus<A> {
    /// The failure to show; a cancelled sign-in is silent.
    pub fn visible_error(&self) -> Option<OAuthErrorKind> {
        self.error.filter(|error| self.state == OAuthState::Failed && *error != OAuthErrorKind::Cancelled)
    }
}

impl KnoxAccount {
    pub fn display_handle(&self) -> String {
        if self.username.is_empty() { format!("user {}", self.user_id) } else { format!("@{}", self.username) }
    }
}

impl OpenRouterAccount {
    pub fn display_handle(&self) -> String {
        let label = self.label.trim();
        if !label.is_empty() {
            return label.to_string();
        }
        match self.creator_user_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) if id.chars().count() > 12 => format!("{}…", id.chars().take(8).collect::<String>()),
            Some(id) => id.to_string(),
            None => "OpenRouter".to_string(),
        }
    }
}
