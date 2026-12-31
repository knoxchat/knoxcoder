// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The account at a provider of models: signed in, waiting for the browser, or signed out.

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div, px};
use knox_types::protocol::oauth::{OAuthErrorKind, OAuthPane};
use knox_view::models::add::{oauth_error_key, open_router_key_url};
use knox_view::state::State;
use knox_view::state::models::CatalogProvider;

use crate::ui::Ui;
use crate::widgets::{Button, ButtonKind, Said, column, label, row, spacer};

struct Account {
    /// The name to show, when there is an account.
    handle: Option<String>,
    /// Where the user sees the key that Knox got.
    key_url: Option<String>,
    pane: OAuthPane,
    error: Option<OAuthErrorKind>,
}

impl Account {
    fn of(state: &State, provider: CatalogProvider) -> Self {
        let signed_out = Self { handle: None, key_url: None, pane: OAuthPane::Disconnected, error: None };
        match provider {
            CatalogProvider::KnoxChat => state.models.knox_oauth.as_ref().map_or(signed_out, |status| Self {
                handle: status.account.as_ref().map(|account| account.display_handle()),
                key_url: None,
                pane: status.state.pane(status.account.is_some()),
                error: status.visible_error(),
            }),
            CatalogProvider::OpenRouter => state.models.open_router_oauth.as_ref().map_or(signed_out, |status| Self {
                handle: status.account.as_ref().map(|account| account.display_handle()),
                key_url: status.account.as_ref().and_then(|account| account.key_hash.as_deref()).filter(|hash| !hash.is_empty()).map(open_router_key_url),
                pane: status.state.pane(status.account.is_some()),
                error: status.visible_error(),
            }),
        }
    }
}

pub fn is_signed_in(state: &State, provider: CatalogProvider) -> bool {
    match provider {
        CatalogProvider::KnoxChat => state.models.knox_oauth.as_ref().is_some_and(|status| status.account.is_some()),
        CatalogProvider::OpenRouter => state.models.open_router_oauth.as_ref().is_some_and(|status| status.account.is_some()),
    }
}

/// `is_compact`: in a row with other things, without the name of the account and the hint.
pub fn draw(ui: &Ui, provider: CatalogProvider, is_compact: bool) -> AnyElement {
    let account = Account::of(&ui.state, provider);
    let is_router = provider == CatalogProvider::OpenRouter;
    let name = ui.text(if is_router { "openrouterAccount" } else { "knoxChatAccount" });
    let line = || row(8.).when(is_compact, |line| line.flex_wrap().justify_end());
    let between = || (!is_compact).then(spacer);
    let content = match account.pane {
        OAuthPane::Connected => {
            let text = ui.text_with("connectedAs", &[("handle", &account.handle.unwrap_or_default())]);
            let manage = account.key_url.map(|url| {
                let shell = ui.shell.clone();
                let button = Button::new(ui, "manage-key").kind(ButtonKind::Outlined).label(ui.text("manageKey"));
                button.on_click(move |_, window, cx| shell.open_link(&url, window, cx))
            });
            let sign_out =
                Button::new(ui, "sign-out").kind(ButtonKind::Outlined).label(ui.text(if is_router { "signOutOpenRouter" } else { "signOutKnoxChat" }));
            let sign_out = sign_out.on_click(ui.act(move |controller| controller.sign_out(provider)));
            let text = label(text.clone()).id("account").role(Role::Status).aria_label(text);
            line().child(text).children(between()).children(manage).child(sign_out)
        }
        OAuthPane::InProgress => {
            let text = ui.text("waitingForBrowser");
            let cancel = Button::new(ui, "cancel").kind(ButtonKind::Outlined).label(ui.text("cancelSignIn"));
            let cancel = cancel.on_click(ui.act(move |controller| controller.cancel_sign_in(provider)));
            line().child(label(text.clone()).id("waiting").role(Role::Status).aria_label(text)).children(between()).child(cancel)
        }
        OAuthPane::Disconnected => {
            let sign_in = Button::new(ui, "sign-in").kind(ButtonKind::Filled).label(ui.text(if is_router { "signInOpenRouter" } else { "signInKnoxStudio" }));
            let sign_in = sign_in.on_click(ui.act(move |controller| controller.start_sign_in(provider)));
            let error = account.error.map(|error| {
                let text = ui.text(oauth_error_key(error, provider));
                div().id("error").role(Role::Alert).aria_label(text.clone()).min_w_0().text_color(ui.error()).child(text).into_any_element()
            });
            if is_compact {
                line().children(error).child(sign_in)
            } else {
                let hint = || {
                    let hint = ui.text(if is_router { "hintSignInOpenRouter" } else { "hintSignInKnoxChat" });
                    div().said("hint", hint.clone()).text_color(ui.muted()).child(hint).into_any_element()
                };
                column(8.).items_start().child(error.unwrap_or_else(hint)).child(sign_in)
            }
        }
    };
    let title = (!is_compact).then(|| div().font_weight(gpui::FontWeight::MEDIUM).child(name.clone()));
    column(12.).id("account-pane").role(Role::Group).aria_label(name).text_size(px(13.)).children(title).child(content).into_any_element()
}
