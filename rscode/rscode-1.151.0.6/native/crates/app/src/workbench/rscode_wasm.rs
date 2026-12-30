//! RSCode's WIT commands use the same registration stack and asynchronous
//! results as extHostCommands.ts registerCommand and $executeContributedCommand.
use std::cell::RefCell;
use std::rc::Rc;

use exthost::scan::ScannedExtension;
use futures::channel::oneshot;
use serde_json::Value;
use zed_extensions::rscode;

use super::Workbench;
use crate::commands::{Outcome, Registration, error_value};

pub(super) struct Running {
    extension: ScannedExtension,
    runtime: Rc<RefCell<rscode::Commands>>,
    registrations: Vec<(String, Registration)>,
}

impl Workbench {
    pub(super) fn stop_rscode_components(&mut self) {
        for running in &self.rscode_wasm {
            if let Some(entry) = rscode::entry(&running.extension.description) {
                running.runtime.replace(rscode::Commands::new(running.extension.location.join(entry)));
            }
        }
    }

    pub(crate) fn set_running_rscode_extensions(&mut self, running: &[ScannedExtension]) {
        self.rscode_wasm.retain_mut(|old| {
            if running.iter().any(|new| {
                new.id == old.extension.id
                    && new.location == old.extension.location
                    && new.description == old.extension.description
            }) {
                return true;
            }
            for (id, registration) in old.registrations.drain(..) {
                self.commands.dispose(&id, registration);
            }
            false
        });
        for extension in running {
            let Some(entry) = rscode::entry(&extension.description) else {
                continue;
            };
            if self
                .rscode_wasm
                .iter()
                .any(|old| old.extension.id == extension.id)
            {
                continue;
            }
            let Some(commands) = extension.description["contributes"]["commands"].as_array() else {
                continue;
            };
            let runtime = Rc::new(RefCell::new(rscode::Commands::new(
                extension.location.join(entry),
            )));
            let mut registrations = Vec::new();
            for (index, command) in commands.iter().enumerate() {
                let Some(id) = command["command"]
                    .as_str()
                    .filter(|id| !id.trim().is_empty())
                else {
                    continue;
                };
                let runtime = Rc::downgrade(&runtime);
                let registration = self.commands.register(id, move |workbench, _, _, cx| {
                    if !workbench.workspace_trust.is_trusted() {
                        return Outcome::error("Trust the workspace to run WebAssembly commands.");
                    }
                    let Some(runtime) = runtime.upgrade() else {
                        return Outcome::error("Extension disposed");
                    };
                    let answer = match runtime.borrow_mut().invoke(index as u32) {
                        Ok(answer) => answer,
                        Err(error) => return Outcome::error(error),
                    };
                    let (sender, receiver) = oneshot::channel();
                    cx.spawn(async move |_, _| {
                        let result = answer
                            .await
                            .unwrap_or_else(|_| Err("Extension disposed".into()));
                        let _ = sender
                            .send(result.map(Value::from).map_err(|error| error_value(&error)));
                    })
                    .detach();
                    Outcome::Pending(receiver)
                });
                registrations.push((id.to_owned(), registration));
            }
            self.rscode_wasm.push(Running {
                extension: extension.clone(),
                registrations,
                runtime,
            });
        }
    }
}
