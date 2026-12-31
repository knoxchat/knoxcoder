//! RSCode command components share Zed's engine and epoch ticker only.
//! No WASI, Zed host calls, or ambient authority enter the component linker.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use serde_json::Value;
use wasmtime::component::{Component, Linker};
use wasmtime::{Store, StoreLimits, StoreLimitsBuilder, UpdateDeadline};

wasmtime::component::bindgen!({ path: "../../../extensions/sdk/wit" });

/// A declaration is the only way to register a command. An invalid
/// executable declaration never selects a different runtime.
pub fn entry(manifest: &Value) -> Option<&str> {
    let wasm = manifest.get("rscodeWasm")?;
    let path = wasm["main"].as_str()?;
    let capabilities = wasm["capabilities"].as_array()?;
    (manifest["engines"]["rscode"].is_string()
        && manifest.get("main").is_none()
        && manifest.get("browser").is_none()
        && wasm["apiVersion"] == "1.0.0"
        && capabilities.len() == 1
        && capabilities[0] == "commands"
        && path.ends_with(".wasm")
        && !path.contains([':', '\\', '\0'])
        && path
            .strip_prefix("./")
            .unwrap_or(path)
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..")))
    .then_some(path)
}

type Reply = oneshot::Sender<Result<u32, String>>;

pub struct Commands {
    path: PathBuf,
    stopped: Arc<AtomicBool>,
    jobs: Option<SyncSender<(u32, Reply)>>,
}

impl Commands {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            stopped: Arc::default(),
            jobs: None,
        }
    }

    /// The workbench checks workspace trust at each invocation. Nothing
    /// starts until then. Bound the queue without blocking the UI thread.
    pub fn invoke(&mut self, index: u32) -> Result<oneshot::Receiver<Result<u32, String>>, String> {
        if self.jobs.is_none() {
            let (sender, receiver) = sync_channel::<(u32, Reply)>(16);
            let path = self.path.clone();
            let stopped = self.stopped.clone();
            std::thread::Builder::new()
                .name("rscode-wasm".into())
                .spawn(move || {
                    let mut instance = None;
                    for (index, reply) in receiver {
                        if stopped.load(Ordering::Relaxed) {
                            break;
                        }
                        if reply.is_canceled() {
                            continue;
                        }
                        let result = invoke(&mut instance, &path, &stopped, index);
                        if result.is_err() {
                            instance = None;
                        }
                        let _ = reply.send(result.map_err(|error| format!("{error:#}")));
                    }
                })
                .map_err(|error| error.to_string())?;
            self.jobs = Some(sender);
        }
        let (reply, result) = oneshot::channel();
        self.jobs
            .as_ref()
            .unwrap()
            .try_send((index, reply))
            .map_err(|error| error.to_string())?;
        Ok(result)
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
    }
}

struct State {
    limits: StoreLimits,
    started: Instant,
}

fn invoke(
    slot: &mut Option<(Store<State>, Extension)>,
    path: &Path,
    stopped: &Arc<AtomicBool>,
    index: u32,
) -> wasmtime::Result<u32> {
    if slot.is_none() {
        const MAX_BYTES: u64 = 8 * 1024 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|error| wasmtime::format_err!("{error}"))?;
        wasmtime::ensure!(bytes.len() as u64 <= MAX_BYTES, "component exceeds 8 MiB");
        let engine = crate::engine::engine();
        let component = Component::from_binary(engine, &bytes)?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(32 << 20)
            .memories(1)
            .tables(2)
            .table_elements(4096)
            .instances(16)
            .build();
        let mut store = Store::new(
            engine,
            State {
                limits,
                started: Instant::now(),
            },
        );
        store.limiter(|state| &mut state.limits);
        let cancelled = stopped.clone();
        store.epoch_deadline_callback(move |store| {
            wasmtime::ensure!(!cancelled.load(Ordering::Relaxed), "extension disposed");
            wasmtime::ensure!(
                store.data().started.elapsed() < Duration::from_secs(2),
                "execution budget exhausted"
            );
            Ok(UpdateDeadline::Continue(1))
        });
        store.set_epoch_deadline(1);
        wasmtime::ensure!(!stopped.load(Ordering::Relaxed), "extension disposed");
        let api = Extension::instantiate(&mut store, &component, &Linker::new(engine))?;
        *slot = Some((store, api));
    }
    let (store, api) = slot.as_mut().unwrap();
    store.data_mut().started = Instant::now();
    store.set_epoch_deadline(1);
    api.rscode_extension_commands().call_invoke(store, index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_commands_component_routes_to_wasm() {
        let manifest: Value = serde_json::from_str(include_str!(
            "../../../../extensions/examples/rust/package.json"
        ))
        .unwrap();
        assert_eq!(entry(&manifest), Some("extension.wasm"));
        for other in [
            include_str!("../../../../extensions/examples/javascript/package.json"),
            include_str!("../../../../extensions/examples/typescript/package.json"),
            r#"{"contributes":{"themes":[]}}"#,
        ] {
            assert!(entry(&serde_json::from_str(other).unwrap()).is_none());
        }
        for (pointer, value) in [
            ("/rscodeWasm/main", json!("../other.wasm")),
            ("/rscodeWasm/apiVersion", json!("2.0.0")),
            ("/rscodeWasm/capabilities", json!([])),
            ("/rscodeWasm/capabilities", json!(["commands", "network"])),
        ] {
            let mut invalid = manifest.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert!(entry(&invalid).is_none());
        }
        for key in ["main", "browser"] {
            let mut invalid = manifest.clone();
            invalid[key] = json!("extension.js");
            assert!(entry(&invalid).is_none());
        }
    }

    #[test]
    fn a_trap_discards_just_that_instance() {
        let path = crate::test_support::rscode_component();
        let mut commands = Commands::new(path.clone());
        let mut other = Commands::new(path);
        assert!(commands.jobs.is_none());
        let call = |commands: &mut Commands, index| {
            futures::executor::block_on(commands.invoke(index).unwrap()).unwrap()
        };
        assert_eq!(call(&mut commands, 0), Ok(42));
        assert!(call(&mut commands, 1).is_err());
        assert_eq!(call(&mut other, 0), Ok(42));
        assert!(call(&mut commands, 2).unwrap_err().contains("execution budget exhausted"));
        assert_eq!(call(&mut commands, 0), Ok(42));
        let running = other.invoke(2).unwrap();
        let queued = other.invoke(0).unwrap();
        drop(other);
        assert!(!matches!(futures::executor::block_on(running), Ok(Ok(_))));
        assert!(futures::executor::block_on(queued).is_err());
        assert_eq!(call(&mut commands, 0), Ok(42));
    }
}

#[cfg(test)]
mod host_tests;
