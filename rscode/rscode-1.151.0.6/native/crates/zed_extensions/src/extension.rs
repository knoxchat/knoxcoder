//! One running Zed extension: its instance lives on a thread of its own, created with the first call, so calls of
//! one extension run one after the other and none on the caller's thread.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use futures::channel::oneshot;
use serde_json::Value;
use wasmtime::component::{Component, Resource};
use wasmtime::{Store, UpdateDeadline};

use crate::host::State;
use crate::process::{STOPPED, seconds};
use crate::wit::{Api, Call};
use crate::{CodeLabel, Command, Completion, DebugAdapterBinary, DebugConfig, DebugRequestKind, DebugScenario, DebugTaskDefinition, Endpoints, Error, ExtensionInfo, Host, Limits, Project, Worktree};

pub struct Extension {
    context: Arc<Context>,
    jobs: Mutex<Option<Sender<Job>>>,
}

struct Context {
    endpoints: Endpoints,
    host: Arc<dyn Host>,
    info: Arc<ExtensionInfo>,
    interrupted: Arc<AtomicBool>,
    limits: Limits,
}

type Job = Box<dyn FnOnce(&mut Slot, &Context) + Send>;

/// What the extension's thread keeps between calls: the compiled component, so a trap does not compile it again,
/// and the instance.
#[derive(Default)]
struct Slot {
    component: Option<(Component, (u16, u16, u16))>,
    instance: Option<Instance>,
}

struct Instance {
    api: Box<dyn Api>,
    store: Store<State>,
}

impl Extension {
    /// Starts nothing: the instance is made by the first call.
    pub fn new(info: ExtensionInfo, host: Arc<dyn Host>, endpoints: Endpoints, limits: Limits) -> Extension {
        let context = Context { endpoints, host, info: Arc::new(info), interrupted: Arc::new(AtomicBool::new(false)), limits };
        Extension { context: Arc::new(context), jobs: Mutex::new(None) }
    }

    pub fn info(&self) -> &ExtensionInfo {
        &self.context.info
    }

    /// Stops the extension: a running call traps within a tick, the queued ones fail, later ones fail at once.
    pub fn stop(&self) {
        self.context.interrupted.store(true, Ordering::Relaxed);
        self.jobs.lock().unwrap().take();
    }

    pub fn language_server_command(&self, server: String, language: String, project: Project) -> impl Future<Output = Result<Command, Error>> + Send + 'static + use<> {
        let work_dir = self.context.info.work_dir.clone();
        let call = self.call(Some(project), move |api, store, worktree| api.language_server_command(store, &server, &language, worktree.expect("a project")));
        async move {
            let mut command = call.await?;
            command.command = crate::host::resolve_command_path(&work_dir, &command.command);
            Ok(command)
        }
    }

    pub fn language_server_initialization_options(&self, server: String, language: String, project: Project) -> impl Future<Output = Result<Option<Value>, Error>> + Send + 'static + use<> {
        json(self.call(Some(project), move |api, store, worktree| api.language_server_initialization_options(store, &server, &language, worktree.expect("a project"))))
    }

    pub fn language_server_workspace_configuration(&self, server: String, project: Project) -> impl Future<Output = Result<Option<Value>, Error>> + Send + 'static + use<> {
        json(self.call(Some(project), move |api, store, worktree| api.language_server_workspace_configuration(store, &server, worktree.expect("a project"))))
    }

    pub fn language_server_initialization_options_schema(&self, server: String, project: Project) -> impl Future<Output = Result<Option<Value>, Error>> + Send + 'static + use<> {
        json(self.call(Some(project), move |api, store, worktree| Ok(Ok(api.language_server_initialization_options_schema(store, &server, worktree.expect("a project"))?))))
    }

    pub fn language_server_workspace_configuration_schema(&self, server: String, project: Project) -> impl Future<Output = Result<Option<Value>, Error>> + Send + 'static + use<> {
        json(self.call(Some(project), move |api, store, worktree| Ok(Ok(api.language_server_workspace_configuration_schema(store, &server, worktree.expect("a project"))?))))
    }

    /// What this extension's server `server` adds to the initialization options of another extension's `target`.
    pub fn language_server_additional_initialization_options(&self, server: String, target: String, project: Project) -> impl Future<Output = Result<Option<Value>, Error>> + Send + 'static + use<> {
        json(self.call(Some(project), move |api, store, worktree| api.language_server_additional_initialization_options(store, &server, &target, worktree.expect("a project"))))
    }

    pub fn language_server_additional_workspace_configuration(&self, server: String, target: String, project: Project) -> impl Future<Output = Result<Option<Value>, Error>> + Send + 'static + use<> {
        json(self.call(Some(project), move |api, store, worktree| api.language_server_additional_workspace_configuration(store, &server, &target, worktree.expect("a project"))))
    }

    pub fn labels_for_completions(&self, server: String, completions: Vec<Completion>) -> impl Future<Output = Result<Vec<Option<CodeLabel>>, Error>> + Send + 'static + use<> {
        self.call(None, move |api, store, _| api.labels_for_completions(store, &server, completions))
    }

    pub fn get_dap_binary(&self, adapter: String, definition: DebugTaskDefinition, user_installed_path: Option<String>, project: Project) -> impl Future<Output = Result<DebugAdapterBinary, Error>> + Send + 'static + use<> {
        let work_dir = self.context.info.work_dir.clone();
        let call = self.call(Some(project), move |api, store, worktree| api.get_dap_binary(store, &adapter, definition, user_installed_path, worktree.expect("a project")));
        async move {
            let mut binary = call.await?;
            binary.command = binary.command.map(|command| crate::host::resolve_command_path(&work_dir, &command));
            Ok(binary)
        }
    }

    pub fn dap_request_kind(&self, adapter: String, config: Value) -> impl Future<Output = Result<DebugRequestKind, Error>> + Send + 'static + use<> {
        self.call(None, move |api, store, _| api.dap_request_kind(store, &adapter, config.to_string()))
    }

    pub fn dap_config_to_scenario(&self, config: DebugConfig) -> impl Future<Output = Result<DebugScenario, Error>> + Send + 'static + use<> {
        self.call(None, move |api, store, _| api.dap_config_to_scenario(store, config))
    }

    /// Queues `work` on the extension's thread, with the project's worktree as a resource when there is a project.
    fn call<R: Send + 'static, W: FnOnce(&dyn Api, &mut Store<State>, Option<Resource<Worktree>>) -> Call<R> + Send + 'static>(&self, project: Option<Project>, work: W) -> impl Future<Output = Result<R, Error>> + Send + 'static + use<R, W> {
        let (sender, receiver) = oneshot::channel();
        let job: Job = Box::new(move |slot, context| {
            let _ = sender.send(run(slot, context, project, work));
        });
        let sent = self.jobs().map(|jobs| jobs.send(job).is_ok()).unwrap_or(false);
        async move {
            if !sent {
                return Err(Error::new(STOPPED));
            }
            receiver.await.unwrap_or_else(|_| Err(Error::new(STOPPED)))
        }
    }

    fn jobs(&self) -> Option<Sender<Job>> {
        if self.context.interrupted.load(Ordering::Relaxed) {
            return None;
        }
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.is_none() {
            let (sender, receiver) = channel::<Job>();
            let context = self.context.clone();
            std::thread::Builder::new()
                .name(format!("zed-extension-{}", context.info.id))
                .spawn(move || {
                    let mut slot = Slot::default();
                    for job in receiver {
                        job(&mut slot, &context);
                    }
                })
                .ok()?;
            *jobs = Some(sender);
        }
        jobs.clone()
    }
}

impl Drop for Extension {
    fn drop(&mut self) {
        self.stop();
    }
}

fn json<F: Future<Output = Result<Option<String>, Error>> + Send + 'static>(call: F) -> impl Future<Output = Result<Option<Value>, Error>> + Send + 'static + use<F> {
    async move {
        match call.await? {
            Some(text) => serde_json::from_str(&text).map(Some).map_err(|error| Error::new(format!("the extension returned invalid JSON: {error}"))),
            None => Ok(None),
        }
    }
}

/// One call on the extension's thread. A trap drops the instance: the next call makes a fresh one.
fn run<R>(slot: &mut Slot, context: &Context, project: Option<Project>, work: impl FnOnce(&dyn Api, &mut Store<State>, Option<Resource<Worktree>>) -> Call<R>) -> Result<R, Error> {
    if context.interrupted.load(Ordering::Relaxed) {
        return Err(Error::new(STOPPED));
    }
    if slot.component.is_none() {
        slot.component = Some(compile(context)?);
    }
    if slot.instance.is_none() {
        let (component, version) = slot.component.as_ref().expect("compiled");
        slot.instance = Some(instantiate(context, component, *version)?);
    }
    let instance = slot.instance.as_mut().expect("instantiated");
    let worktree = project.as_ref().and_then(|project| project.worktree(project.worktree).cloned());
    instance.store.data_mut().project = project;
    let resource = match worktree.map(|worktree| instance.store.data_mut().push_worktree(worktree)).transpose() {
        Ok(resource) => resource,
        Err(error) => return Err(Error::trap(&error)),
    };
    let rep = resource.as_ref().map(Resource::rep);
    instance.store.data_mut().clock.start();
    instance.store.set_epoch_deadline(1);
    let result = work(instance.api.as_ref(), &mut instance.store, resource);
    if let Some(rep) = rep {
        let _ = instance.store.data_mut().table.delete(Resource::<Worktree>::new_own(rep));
    }
    instance.store.data_mut().project = None;
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(message)) => Err(Error::new(message)),
        Err(error) => {
            slot.instance = None;
            Err(Error::trap(&error))
        }
    }
}

/// The extension's `extension.wasm` compiled, with the API version it names.
fn compile(context: &Context) -> Result<(Component, (u16, u16, u16)), Error> {
    let path = context.info.location.join("extension.wasm");
    let wasm = std::fs::read(&path).map_err(|error| Error::new(format!("{}: {error}", path.display())))?;
    let version = crate::engine::api_version(&wasm).ok_or_else(|| Error::new(format!("{} names no zed:api-version", path.display())))?;
    let component = Component::new(crate::engine::engine(), &wasm).map_err(|error| Error::trap(&error))?;
    Ok((component, version))
}

fn instantiate(context: &Context, component: &Component, version: (u16, u16, u16)) -> Result<Instance, Error> {
    let engine = crate::engine::engine();
    let state = State::new(context.info.clone(), context.host.clone(), context.endpoints.clone(), context.limits, context.interrupted.clone()).map_err(Error::new)?;
    let mut store = Store::new(engine, state);
    store.epoch_deadline_callback(|store| {
        let state = store.data();
        if state.clock.is_interrupted() {
            wasmtime::bail!("{STOPPED}");
        }
        if state.clock.guest_time() > state.limits.guest {
            wasmtime::bail!("the extension ran for more than {}", seconds(state.limits.guest));
        }
        Ok(UpdateDeadline::Continue(1))
    });
    store.data_mut().clock.start();
    store.set_epoch_deadline(1);
    let api = crate::wit::instantiate(&mut store, component, version).map_err(|error| Error::trap(&error))?;
    api.init_extension(&mut store).map_err(|error| Error::trap(&error))?;
    Ok(Instance { api, store })
}
