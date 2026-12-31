// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox was used for: the data that the user collects, and the tokens that were spent (`core/core/stats.ts`).

use crate::Core;
use crate::history::blocking;
use knox_config::dev_data::{self, tokens};
use knox_config::fetch::Guarded;
use knox_config::policy::network::{self, NetworkMode, NetworkPolicy};
use knox_llm::http::Http;
use knox_types::protocol::core::{DevdataLog, GetTokensPerDay, GetTokensPerModel, GetTokensPerModelWithCost};
use knox_util::log::Logger;
use std::sync::Arc;

const LOG: Logger = Logger("DevData");

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: DevdataLog| async move {
        // Nobody waits for the servers that get a copy.
        let logging = Arc::clone(&core);
        core.spawn(async move { logging.log_dev_data(&request).await });
        Ok(())
    });
    core.on(|_, _: GetTokensPerDay| async move { blocking(tokens::per_day).await? });
    core.on(|_, _: GetTokensPerModel| async move { blocking(tokens::per_model).await? });
    core.on(|core, _: GetTokensPerModelWithCost| async move { Ok(core.models.catalogs().with_cost(blocking(tokens::per_model).await??)) });
}

impl Core {
    async fn log_dev_data(&self, event: &DevdataLog) {
        let info = self.ide.ide_info().await.inspect_err(|error| LOG.debug(format_args!("the editor does not tell its name: {error:#}"))).ok();
        let profile_id = self.config.profiles().selected_profile_id.unwrap_or_default();
        let config = self.current_config().await;
        let destinations = config.as_ref().map(|config| config.data.as_slice()).unwrap_or_default();
        let policy = match self.ide.ide_settings().await {
            Ok(settings) => network::resolve(&settings),
            // Without the settings nothing is sent.
            Err(_) => NetworkPolicy { mode: NetworkMode::Deny, ..NetworkPolicy::default() },
        };
        dev_data::log(event, info.as_ref(), &profile_id, destinations, &Guarded { http: &Http::default(), policy }).await;
    }
}
