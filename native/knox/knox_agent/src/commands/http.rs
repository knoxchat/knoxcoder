// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/http`: the answer of a server of the user's own (`http.ts`).

use super::{Call, Output, answer};
use crate::context::web::{Reach, json_header, reason};
use anyhow::{Context as _, ensure};
use knox_config::fetch::Request;
use knox_config::text::unquote;
use knox_util::i18n::t;
use knox_util::js;
use serde_json::json;

pub fn run(call: Call) -> Output {
    answer(async move {
        let url = call.params.text("url").with_context(|| t("urlNotDefined"))?;
        let body = js::stringify(&json!({ "input": unquote(&call.input) }))?;
        let request = Request { url, headers: vec![json_header()], body: Some(body), ..Request::default() };
        let response = call.cx.services.web.send(&*call.cx.ide, request, Reach::Configured).await?;
        ensure!(response.status == 200, if response.body.is_empty() { reason(response.status) } else { response.body });
        Ok(response.body)
    })
}
