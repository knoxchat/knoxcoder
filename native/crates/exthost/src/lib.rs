//! Parent side of the extension host connection: starts the host process on Bun or Node,
//! speaks `PersistentProtocol` over a Unix socket (a named pipe on Windows), and runs the Ready / init data / Initialized handshake.

pub mod activation_events;
pub mod console;
pub mod electron_secrets;
pub mod extension_development;
pub mod extension_management;
pub mod extension_validator;
pub mod frame;
mod inside;
#[cfg(windows)]
mod job;
pub mod language_packs;
pub mod main_thread_bulk_edits;
pub mod main_thread_configuration;
pub mod main_thread_files;
pub mod main_thread_secret_state;
pub mod main_thread_storage;
pub mod main_thread_workspace;
pub mod proposed_api;
pub mod proxy_ids;
pub mod request;
pub mod rpc;
pub mod scan;
pub mod main_thread;
pub mod session;
pub mod settings_file_system;
pub mod sign;
pub mod stores;
pub mod targz;
pub mod utc;
pub mod zed_manifest;
pub mod zip;
#[cfg(windows)]
pub mod pipe;

use std::cell::RefCell;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use frame::{Frame, FrameReader, FrameType, encode_frame};
#[cfg(windows)]
use pipe::{Listener, Stream};

/// Stops a console child of the GUI-subsystem app from opening a console window on Windows: it gets a console with no
/// window, and its own console children share it. For a child that starts console programs (the extension host:
/// git, language servers) or reads its console (chcp). Windows starts a conhost.exe for each such console.
pub fn hide_console(command: &mut Command) {
    // CREATE_NO_WINDOW
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(not(windows))]
    let _ = command;
}

/// Starts a console child that starts no console program of its own (ripgrep, curl, netstat, a Bun worker) with no
/// console at all on Windows: no conhost.exe, which `hide_console` costs each start (port/notes.md, "Console children
/// on Windows"). Its stdio must be piped or null. A console program it started would open a visible console window.
pub fn detach_console(command: &mut Command) {
    // DETACHED_PROCESS
    #[cfg(windows)]
    command.creation_flags(0x0000_0008);
    #[cfg(not(windows))]
    let _ = command;
}

/// Keep this guard until the child finishes. Windows closes the job on task drop or process exit,
/// even if the child is stuck and the parent never runs its destructors.
#[must_use]
pub struct BackgroundJob {
    #[cfg(windows)]
    _handle: std::os::windows::io::OwnedHandle,
}

impl BackgroundJob {
    /// A console program with piped or null stdio and no console children of its own.
    pub fn spawn_leaf(command: &mut Command) -> std::io::Result<(Child, Self)> {
        detach_console(command);
        Self::spawn(command)
    }

    fn spawn(command: &mut Command) -> std::io::Result<(Child, Self)> {
        #[cfg(windows)]
        {
            let (child, handle) = job::spawn(command)?;
            Ok((child, Self { _handle: handle }))
        }
        #[cfg(not(windows))]
        Ok((command.spawn()?, Self {}))
    }
}

/// On Linux the kernel kills the child when its spawning thread exits, even if the app was killed.
/// Only for a thread that stays with the child until it exits (host session or synchronous request).
fn background_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg(target_os = "linux")]
    if let Some(setpriv) = setpriv() {
        let mut command = Command::new(setpriv);
        command.args(["--pdeathsig", "KILL", "--"]).arg(program);
        return command;
    }
    Command::new(program)
}

#[cfg(target_os = "linux")]
fn setpriv() -> Option<&'static Path> {
    static SETPRIV: std::sync::OnceLock<Option<&'static Path>> = std::sync::OnceLock::new();
    *SETPRIV.get_or_init(|| ["/usr/bin/setpriv", "/bin/setpriv"].into_iter().map(Path::new).find(|path| path.is_file()))
}

/// The test's end of an `ExtensionHost::silent` socket.
#[cfg(any(test, feature = "test-support"))]
pub type SilentPeer = Stream;

/// port/product.json's `nameLong`, the name every message shows (the app's product.rs reads the same overlay).
pub fn product_name() -> &'static str {
    static NAME: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let overlay: serde_json::Value = serde_json::from_str(include_str!("../../../../port/product.json")).expect("port/product.json is JSON");
        overlay["nameLong"].as_str().expect("port/product.json has nameLong").to_owned()
    });
    &NAME
}

/// The JavaScript runtime the extension host runs on. Node is the control for Bun.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    Bun,
    Node,
}

/// Where a bundled runtime may live, in priority order. On macOS `Contents/Resources` comes before the
/// executable's own folder: `Contents/MacOS/bun` makes LaunchServices give the extension host its own app
/// registration and a second Dock icon. The second candidate reads bundles made before this change.
fn bundled_runtime_paths(exe: &Path, file: &str) -> Vec<PathBuf> {
    let dir = exe.parent();
    let mut paths = Vec::new();
    if cfg!(target_os = "macos")
        && exe.ends_with("Contents/MacOS/knoxcoder")
        && let Some(contents) = dir.and_then(Path::parent)
    {
        paths.push(contents.join("Resources").join(file));
    }
    if let Some(dir) = dir {
        paths.push(dir.join(file));
    }
    paths
}

impl Runtime {
    /// The bundled runtime, else the one on PATH. A macOS bundle ships bun in Contents/Resources: a Mach-O in
    /// Contents/MacOS is registered by LaunchServices as a second GUI app of the bundle, which paints a second,
    /// bouncing Dock icon for the extension host. Older bundles keep it beside rscode and are still accepted.
    pub fn executable(self) -> PathBuf {
        let name = match self {
            Runtime::Bun => "bun",
            Runtime::Node => "node",
        };
        let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        let bundled = std::env::current_exe().ok().and_then(|exe| bundled_runtime_paths(&exe, &file).into_iter().find(|path| path.is_file()));
        bundled.unwrap_or_else(|| PathBuf::from(name))
    }

    fn runtime_args(self) -> &'static [&'static str] {
        match self {
            // Git needs the "module-sync" export of file-type. Bun 1.4.5 needs the flag to resolve it.
            // Bun loads `.env` from its working directory, which is wherever the app was started: a project's
            // ANTHROPIC_*/OPENAI_*/AWS_* keys would reach every extension's process.env. Node and VS Code load none.
            Runtime::Bun => &["--conditions=module-sync", "--no-env-file"],
            Runtime::Node => &[],
        }
    }
}

/// The oldest Bun the extension host runs on: `--conditions=module-sync` and the require interceptor's Bun path
/// (port/notes.md "Bun (1.4.5)") need it, and package-app bundles exactly this version. An older Bun on PATH
/// loads the git extension's native modules through the interceptor as MODULE_NOT_FOUND, failing the extension
/// without naming the cause.
const MIN_BUN_VERSION: (u32, u32, u32) = (1, 4, 5);

/// The version in `bun --version` output ("1.4.5", with any suffix after the number ignored).
fn parse_version(output: &str) -> Option<(u32, u32, u32)> {
    let start = output.find(|c: char| c.is_ascii_digit())?;
    let number: String = output[start..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let mut numbers = number.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    Some((numbers.next()?, numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)))
}

fn bun_supported(version_output: &str) -> bool {
    parse_version(version_output).is_some_and(|version| version >= MIN_BUN_VERSION)
}

/// Node 22.12 enables `require(esm)` by default, which Git needs for `file-type` (see `runtime_args`).
const MIN_NODE_VERSION: (u32, u32, u32) = (22, 12, 0);

/// What `bun --version` says about a Bun.
enum BunCheck {
    Supported,
    /// It runs, but is older than `MIN_BUN_VERSION`.
    TooOld(String),
    /// It does not run: missing, or killed before it prints, as a build for a newer x86-64 level is by SIGILL on an
    /// older CPU (rscode#1086).
    CannotRun(String),
}

fn check_bun(exe: &Path) -> BunCheck {
    let (major, minor, patch) = MIN_BUN_VERSION;
    let needs = format!("the extension host needs Bun {major}.{minor}.{patch} or newer");
    let remedy = format!("the packaged app bundles Bun {major}.{minor}.{patch}, or put a newer Bun first on PATH");
    let mut version = Command::new(exe);
    version.arg("--version");
    hide_console(&mut version);
    match version.output() {
        Ok(output) if output.status.success() => {
            let found = String::from_utf8_lossy(&output.stdout);
            let found = found.trim();
            if bun_supported(found) {
                BunCheck::Supported
            } else {
                BunCheck::TooOld(format!("{needs} (found {found} at {}); {remedy}", exe.display()))
            }
        }
        Ok(output) => BunCheck::CannotRun(format!("{needs}: `{} --version` failed ({}); {remedy}", exe.display(), output.status)),
        Err(error) => BunCheck::CannotRun(format!("{needs} (no Bun runs at {}: {error}); {remedy}", exe.display())),
    }
}

/// Why `exe` cannot run the extension host, or None when it can. Only Bun is checked: Node is the control.
#[cfg(test)]
fn bun_version_error(exe: &Path) -> Option<String> {
    match check_bun(exe) {
        BunCheck::Supported => None,
        BunCheck::TooOld(message) | BunCheck::CannotRun(message) => Some(message),
    }
}

/// Whether `exe` is a Node the extension host runs on.
fn node_runs(exe: &Path) -> bool {
    let mut version = Command::new(exe);
    version.arg("--version");
    hide_console(&mut version);
    version.output().is_ok_and(|output| output.status.success() && parse_version(&String::from_utf8_lossy(&output.stdout)).is_some_and(|version| version >= MIN_NODE_VERSION))
}

/// The runtime the host starts on. A Bun that does not run at all falls back to a Node that does, as `--node` would
/// (rscode#1086): even Bun's baseline build needs x86-64-v2. A Bun that runs but is too old is refused by name.
fn pick_runtime(runtime: Runtime, bun: &Path, node: &Path) -> anyhow::Result<Runtime> {
    if runtime != Runtime::Bun {
        return Ok(runtime);
    }
    match check_bun(bun) {
        BunCheck::Supported => Ok(Runtime::Bun),
        BunCheck::TooOld(message) => Err(anyhow::anyhow!(message)),
        BunCheck::CannotRun(message) if node_runs(node) => {
            eprintln!("[Extension Host] {message}; starting the extension host on Node at {}", node.display());
            Ok(Runtime::Node)
        }
        BunCheck::CannotRun(message) => {
            let (major, minor, _) = MIN_NODE_VERSION;
            Err(anyhow::anyhow!("{message}. If this CPU cannot run Bun (it needs x86-64-v2), put Node {major}.{minor} or newer on PATH, which KnoxCoder then uses, or start KnoxCoder with --node"))
        }
    }
}

/// Picks the runtime before spawning the host. Only a supported Bun is cached (every window starts a host), so
/// upgrading Bun in place and restarting the extension host needs no app restart.
fn check_bun_version(runtime: Runtime) -> anyhow::Result<Runtime> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static SUPPORTED: AtomicBool = AtomicBool::new(false);
    if runtime != Runtime::Bun || SUPPORTED.load(Ordering::Relaxed) {
        return Ok(runtime);
    }
    let picked = pick_runtime(runtime, &Runtime::Bun.executable(), &Runtime::Node.executable())?;
    if picked == Runtime::Bun {
        SUPPORTED.store(true, Ordering::Relaxed);
    }
    Ok(picked)
}

/// One-byte messages of extensionHostProtocol.ts.
const MESSAGE_INITIALIZED: u8 = 1;
const MESSAGE_READY: u8 = 2;
const MESSAGE_TERMINATE: u8 = 3;

pub fn proxy_id(name: &str) -> u8 {
    let index = proxy_ids::PROXY_NAMES.iter().position(|n| *n == name).unwrap_or_else(|| panic!("unknown proxy {name}"));
    u8::try_from(index + 1).expect("more than 255 proxies")
}

pub fn proxy_name(rpc_id: u8) -> &'static str {
    // The ids are one-based, so 0 is no proxy; the subtraction is checked to keep a raw-from-the-wire 0 from
    // underflowing where overflow checks are on (#632).
    rpc_id.checked_sub(1).and_then(|index| proxy_ids::PROXY_NAMES.get(index as usize)).copied().unwrap_or("<unknown proxy>")
}

pub enum Incoming {
    Message(Vec<u8>),
    Closed,
    /// Work for the session that came from elsewhere (`Waker::wake`).
    Wake,
}

/// What a session waits on: its host's messages and the wakes of its `Waker`s. Made before the host starts, so the
/// workbench can queue work for a session that is not up yet.
pub struct Inbox {
    shutdown: HostShutdown,
    receiver: Receiver<Incoming>,
}

impl Default for Inbox {
    fn default() -> Self {
        let (sender, receiver) = channel();
        let shutdown = HostShutdown(Arc::new(WindowSession { id: unique(), closed: AtomicBool::new(false), sender }));
        Inbox { shutdown, receiver }
    }
}

impl Inbox {
    pub fn waker(&self) -> Waker {
        Waker(self.shutdown.0.sender.clone())
    }

    pub fn shutdown_handle(&self) -> HostShutdown {
        self.shutdown.clone()
    }
}

struct WindowSession {
    id: u64,
    closed: AtomicBool,
    sender: Sender<Incoming>,
}

/// The window owns this handle before spawning its session. A replacement gets a fresh handle,
/// so closing a window or stopping its old generation can only cancel that session's process.
#[derive(Clone)]
pub struct HostShutdown(Arc<WindowSession>);

impl HostShutdown {
    pub fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::Acquire)
    }

    pub fn close(&self) {
        if self.0.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut hosts = HOSTS.0.lock().unwrap();
        if let Some(host) = hosts.starting.get_mut(&self.0.id) {
            host.cancel();
        }
        let running = hosts.running.get(&self.0.id).cloned();
        drop(hosts);
        if let Some(host) = running {
            host.stop();
        }
        let _ = self.0.sender.send(Incoming::Closed);
    }
}

/// Ends the session's wait for its host after work for it was queued elsewhere: by the workbench, a file watcher or a
/// search.
#[derive(Clone)]
pub struct Waker(Sender<Incoming>);

impl Waker {
    pub fn wake(&self) {
        let _ = self.0.send(Incoming::Wake);
    }
}

/// A queue's sender whose items wake the session that reads the queue; one from a bare `Sender` wakes nothing.
pub struct WakingSender<T> {
    sender: Sender<T>,
    waker: Option<Waker>,
}

impl<T> WakingSender<T> {
    pub fn new(sender: Sender<T>, waker: Waker) -> Self {
        WakingSender { sender, waker: Some(waker) }
    }

    pub fn send(&self, item: T) -> Result<(), std::sync::mpsc::SendError<T>> {
        self.sender.send(item)?;
        if let Some(waker) = &self.waker {
            waker.wake();
        }
        Ok(())
    }
}

impl<T> Clone for WakingSender<T> {
    fn clone(&self) -> Self {
        WakingSender { sender: self.sender.clone(), waker: self.waker.clone() }
    }
}

impl<T> From<Sender<T>> for WakingSender<T> {
    fn from(sender: Sender<T>) -> Self {
        WakingSender { sender, waker: None }
    }
}

struct WriterState {
    stream: Stream,
    outgoing_id: u32,
    incoming_id: u32,
}

/// extensionHostStarter.ts `extensionHostGraceTimeMs`: how long a host sent Terminate has to deactivate its extensions
/// and exit before it is killed (utilityProcess.ts `WindowUtilityProcess` `windowLifecycleGraceTime`, and the app quit's
/// `_waitForAllExit(6000)`). The host itself gives `deactivate` at most 5 s (extHostExtensionService.ts `terminate`).
pub const GRACE_TIME: Duration = Duration::from_millis(6000);

/// Chromium's `base::EnsureProcessTerminated` (kill_posix.cc `BackgroundReaper`): a child still running this long after
/// SIGTERM gets SIGKILL.
const KILL_WAIT: Duration = Duration::from_secs(2);

/// How long a host can take from its drop to its reaping: its grace, the kill's wait, and a margin.
const EXIT_BOUND: Duration = GRACE_TIME.saturating_add(KILL_WAIT).saturating_add(Duration::from_millis(500));

/// A started extension host. Dropping it sends Terminate and returns at once; a thread of its own then gives the
/// process `GRACE_TIME` to exit, as utilityProcess.ts `waitForExit` does, then kills it (SIGTERM, as Electron's
/// `UtilityProcess.kill`). Only the host process is signalled: its children (a language server, a CLI) are left to
/// end on their own when their pipes to it close, as they are under VS Code. `wait_for_exits` waits for them all, and
/// the thread that spawned a host ends only once it was reaped (`SPAWNED`).
pub struct ExtensionHost {
    process: Arc<RunningHost>,
    incoming: Receiver<Incoming>,
}

#[derive(Default)]
struct Hosts {
    shutting_down: bool,
    live: usize,
    running: std::collections::HashMap<u64, Arc<RunningHost>>,
    /// During the handshake shutdown must be able to interrupt even a blocked write of init data.
    starting: std::collections::HashMap<u64, HandshakeProcess>,
}

static HOSTS: std::sync::LazyLock<(Mutex<Hosts>, Condvar)> = std::sync::LazyLock::new(Default::default);

/// One host's process reaped: set by its exit thread, waited for by the thread that spawned it.
#[derive(Default)]
struct Reaped {
    done: Mutex<bool>,
    changed: Condvar,
}

impl Reaped {
    fn set(&self) {
        *self.done.lock().unwrap() = true;
        self.changed.notify_all();
    }

    fn is_set(&self) -> bool {
        *self.done.lock().unwrap()
    }

    /// Waits until it is set or `deadline` passes.
    fn wait_until(&self, deadline: Instant) {
        let mut done = self.done.lock().unwrap();
        while !*done {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            done = self.changed.wait_timeout(done, left).unwrap().0;
        }
    }
}

/// The hosts a thread spawned and not yet reaped. Its destructor runs when the thread ends and waits for them.
struct SpawnedHosts(RefCell<Vec<Arc<Reaped>>>);

impl Drop for SpawnedHosts {
    fn drop(&mut self) {
        let deadline = Instant::now() + EXIT_BOUND;
        for reaped in self.0.get_mut().drain(..) {
            reaped.wait_until(deadline);
        }
    }
}

thread_local! {
    /// On Linux the host runs under `setpriv --pdeathsig KILL` (`background_command`): the kernel kills it when the THREAD
    /// that spawned it ends, the window's `exthost-session`, which ends right after its drop. So that thread does not
    /// end before the hosts it spawned were reaped: the drop's exit thread gives them their grace, and this waits for
    /// it, at most `EXIT_BOUND`. Nothing joins that thread, so no window, restart or quit waits on it; a process that
    /// exits (after `wait_for_exits`, or killed) ends it without the wait, and the signal then kills the hosts, as
    /// #566 meant.
    static SPAWNED: SpawnedHosts = const { SpawnedHosts(RefCell::new(Vec::new())) };
}

/// Counts one launch from before spawn through reaping, including every startup error.
struct HostLifetime(Arc<Reaped>);

impl HostLifetime {
    fn register() -> anyhow::Result<Self> {
        let mut hosts = HOSTS.0.lock().unwrap();
        anyhow::ensure!(!hosts.shutting_down, "extension hosts are shutting down");
        hosts.live += 1;
        drop(hosts);
        let reaped = Arc::new(Reaped::default());
        SPAWNED.with(|spawned| {
            let mut spawned = spawned.0.borrow_mut();
            spawned.retain(|host| !host.is_set());
            spawned.push(reaped.clone());
        });
        Ok(Self(reaped))
    }
}

impl Drop for HostLifetime {
    fn drop(&mut self) {
        self.0.set();
        HOSTS.0.lock().unwrap().live -= 1;
        HOSTS.1.notify_all();
    }
}

fn kill_and_wait(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

struct HandshakeProcess {
    child: Child,
    job: BackgroundJob,
    incoming: Sender<Incoming>,
}

impl HandshakeProcess {
    fn cancel(&mut self) {
        let _ = self.child.kill();
        let _ = self.incoming.send(Incoming::Closed);
    }
}

/// Owns the starting child until the final handshake message. Quit can signal the child while the
/// launching thread is accepting, reading READY/INITIALIZED or writing init data.
struct StartingHost {
    session: Option<u64>,
}

impl StartingHost {
    fn spawn(command: &mut Command, inbox: &Inbox) -> anyhow::Result<Self> {
        let (mut child, job) = BackgroundJob::spawn(command)?;
        let session = inbox.shutdown.0.id;
        let mut hosts = HOSTS.0.lock().unwrap();
        if hosts.shutting_down || inbox.shutdown.is_closed() {
            drop(hosts);
            kill_and_wait(&mut child);
            anyhow::bail!("extension hosts are shutting down");
        }
        hosts.starting.insert(session, HandshakeProcess { child, job, incoming: inbox.shutdown.0.sender.clone() });
        Ok(Self { session: Some(session) })
    }

    fn finish(mut self, lifetime: &mut Option<HostLifetime>, writer: Arc<Mutex<WriterState>>, shutdown: &HostShutdown) -> anyhow::Result<Arc<RunningHost>> {
        let mut hosts = HOSTS.0.lock().unwrap();
        anyhow::ensure!(!hosts.shutting_down && !shutdown.is_closed(), "extension hosts are shutting down");
        let session = self.session.take().expect("pending handshake");
        let host = hosts.starting.remove(&session).expect("registered starting child");
        let process = RunningHost::new(session, host.child, host.job, lifetime.take(), writer, GRACE_TIME);
        hosts.running.insert(session, process.clone());
        Ok(process)
    }
}

impl Drop for StartingHost {
    fn drop(&mut self) {
        let Some(session) = self.session else { return };
        let child = HOSTS.0.lock().unwrap().starting.remove(&session);
        if let Some(mut host) = child {
            kill_and_wait(&mut host.child);
        }
    }
}

/// extensionHostStarter.ts `onWillShutdown`: refuse new launches, cancel incomplete handshakes
/// and wait for every registered process to be reaped, up to the shutdown bound.
pub fn wait_for_exits() {
    let deadline = Instant::now() + EXIT_BOUND;
    let mut hosts = HOSTS.0.lock().unwrap();
    hosts.shutting_down = true;
    for host in hosts.starting.values_mut() {
        host.cancel();
    }
    let running = hosts.running.values().cloned().collect::<Vec<_>>();
    drop(hosts);
    for host in running {
        host.stop();
    }
    let mut hosts = HOSTS.0.lock().unwrap();
    while hosts.live > 0 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            // The deadline escalates shutdown even if an exit thread has not run yet. Reap
            // through the owned child handles before main exits.
            for host in hosts.starting.values_mut() {
                kill_and_wait(&mut host.child);
            }
            let remaining = hosts.running.values().cloned().collect::<Vec<_>>();
            drop(hosts);
            for process in remaining {
                kill_and_wait(&mut process.child.lock().unwrap().child);
                process.finish();
            }
            return;
        }
        hosts = HOSTS.1.wait_timeout(hosts, left).unwrap().0;
    }
}

/// Retain the Windows job through reaping. Close its handle before notifying quit and the spawning thread.
struct ExitResources {
    _job: BackgroundJob,
    _lifetime: Option<HostLifetime>,
}

struct ManagedChild {
    child: Child,
    resources: Option<ExitResources>,
}

/// The session and app shutdown share ownership after INITIALIZED. Neither needs the other thread
/// to make progress to start the shutdown timer. All waits and signals use the same child handle.
struct RunningHost {
    session: u64,
    child: Mutex<ManagedChild>,
    writer: Arc<Mutex<WriterState>>,
    stopping: AtomicBool,
    grace: Duration,
}

impl RunningHost {
    fn new(session: u64, child: Child, job: BackgroundJob, lifetime: Option<HostLifetime>, writer: Arc<Mutex<WriterState>>, grace: Duration) -> Arc<Self> {
        let resources = Some(ExitResources { _job: job, _lifetime: lifetime });
        Arc::new(Self { session, child: Mutex::new(ManagedChild { child, resources }), writer, stopping: AtomicBool::new(false), grace })
    }

    fn stop(self: &Arc<Self>) {
        if self.stopping.swap(true, Ordering::Relaxed) {
            return;
        }
        if self.grace.is_zero() {
            // The test-only silent host has no protocol consumer.
            kill_and_wait(&mut self.child.lock().unwrap().child);
            self.finish();
            return;
        }
        let deadline = Instant::now() + self.grace;
        let process = self.clone();
        std::thread::Builder::new().name("exthost-exit".into()).spawn(move || {
            process.reap(deadline);
            process.finish();
        }).expect("spawn exthost exit thread");
        let writer = self.writer.clone();
        std::thread::Builder::new().name("exthost-terminate".into()).spawn(move || {
            send_regular(&writer, vec![MESSAGE_TERMINATE]);
        }).expect("spawn exthost terminate thread");
    }

    fn finish(self: &Arc<Self>) {
        HOSTS.0.lock().unwrap().running.remove(&self.session);
        // Release outside both locks: dropping the lifetime takes the registry lock.
        let resources = self.child.lock().unwrap().resources.take();
        drop(resources);
    }

    fn exited_by(&self, deadline: Instant) -> bool {
        loop {
            if matches!(self.child.lock().unwrap().child.try_wait(), Ok(Some(_))) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }

    fn reap(&self, deadline: Instant) {
        if self.exited_by(deadline) {
            return;
        }
        #[cfg(unix)]
        {
            let mut child = self.child.lock().unwrap();
            if matches!(child.child.try_wait(), Ok(None)) {
                let pid = libc::pid_t::try_from(child.child.id()).expect("a pid fits pid_t");
                // SAFETY: this is our unreaped child. Holding its lock excludes every concurrent wait through the signal.
                unsafe { libc::kill(pid, libc::SIGTERM) };
            }
            drop(child);
            if self.exited_by(deadline + KILL_WAIT) {
                return;
            }
        }
        kill_and_wait(&mut self.child.lock().unwrap().child);
    }
}

pub struct HostOptions<'a> {
    pub runtime: Runtime,
    /// out-exthost/bootstrap-exthost.js
    pub entry: &'a Path,
    pub extra_env: Vec<(String, String)>,
    pub extra_args: Vec<String>,
    pub inbox: Inbox,
}

impl ExtensionHost {
    /// Starts the host and completes the handshake with `init_data` (an `IExtensionHostInitData`).
    pub fn start(options: HostOptions, init_data: &impl serde::Serialize) -> anyhow::Result<Self> {
        anyhow::ensure!(!options.inbox.shutdown.is_closed(), "extension host session closed");
        let runtime = check_bun_version(options.runtime)?;
        let mut lifetime = Some(HostLifetime::register()?);
        #[cfg(unix)]
        let socket_path = std::env::temp_dir().join(format!("vscode-gpui-exthost-{}-{}.sock", std::process::id(), unique()));
        // A killed earlier process with the same (reused) pid leaves its socket file; bind fails with EADDRINUSE.
        #[cfg(unix)]
        let _ = std::fs::remove_file(&socket_path);
        #[cfg(windows)]
        let socket_path = PathBuf::from(pipe::random_ipc_handle());
        let mut listener = Listener::bind(&socket_path)?;

        let mut command = background_command(runtime.executable());
        match std::env::current_exe() {
            Ok(path) => command.env("VSCODE_EXEC_PATH", path),
            Err(_) => command.env_remove("VSCODE_EXEC_PATH"),
        };
        command
            .args(runtime.runtime_args())
            .args(options.extra_args)
            .arg(options.entry)
            .arg("--skipWorkspaceStorageLock")
            .env("VSCODE_PID", std::process::id().to_string())
            .env("VSCODE_EXTHOST_IPC_HOOK", &socket_path)
            .env("VSCODE_HANDLES_UNCAUGHT_ERRORS", "true")
            // Bun uploads crash reports to bun.report unless DO_NOT_TRACK is set; the port sends nothing.
            .env("DO_NOT_TRACK", "1")
            .envs(options.extra_env);
        hide_console(&mut command);
        let result = Self::handshake(&mut command, &mut listener, options.inbox, init_data, &mut lifetime);
        // The listener accepts exactly one connection. Remove its name even when spawn or the handshake failed.
        #[cfg(unix)]
        let _ = std::fs::remove_file(socket_path);
        result
    }

    fn handshake(command: &mut Command, listener: &mut Listener, inbox: Inbox, init_data: &impl serde::Serialize, lifetime: &mut Option<HostLifetime>) -> anyhow::Result<Self> {
        let starting = StartingHost::spawn(command, &inbox)?;
        let stream = accept_with_timeout(listener, Duration::from_secs(30), &inbox.shutdown)?;
        let reader_stream = stream.try_clone()?;
        let writer = Arc::new(Mutex::new(WriterState { stream, outgoing_id: 0, incoming_id: 0 }));
        let Inbox { shutdown, receiver: incoming } = inbox;
        spawn_reader(reader_stream, writer.clone(), shutdown.0.sender.clone());
        Self::expect_one_byte(&incoming, MESSAGE_READY)?;
        send_regular(&writer, serde_json::to_vec(init_data)?);
        Self::expect_one_byte(&incoming, MESSAGE_INITIALIZED)?;
        Ok(Self { process: starting.finish(lifetime, writer, &shutdown)?, incoming })
    }

    fn expect_one_byte(incoming: &Receiver<Incoming>, expected: u8) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match incoming.recv_timeout(deadline.saturating_duration_since(Instant::now()))? {
                Incoming::Message(bytes) if bytes == [expected] => return Ok(()),
                Incoming::Message(bytes) => anyhow::bail!("expected handshake message {expected}, got {bytes:?}"),
                Incoming::Closed => anyhow::bail!("extension host closed the socket during the handshake"),
                // The work stays queued for the session's first look after the handshake.
                Incoming::Wake => {}
            }
        }
    }

    /// Sends one Regular message (an RPC message after the handshake).
    pub fn send(&self, data: Vec<u8>) {
        send_regular(&self.process.writer, data);
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<Incoming> {
        self.incoming.recv_timeout(timeout).ok()
    }

    pub fn try_recv(&self) -> Option<Incoming> {
        self.incoming.try_recv().ok()
    }

    /// `MessageType.Terminate`: the host deactivates its extensions (at most 5 s) and exits.
    pub fn terminate(&self) {
        self.process.stop();
    }

    /// True once shutdown started, including when the protocol writer is blocked.
    pub fn terminated(&self) -> bool {
        self.process.stopping.load(Ordering::Relaxed)
    }

    /// The host process's id.
    pub fn pid(&self) -> u32 {
        self.process.child.lock().unwrap().child.id()
    }

    /// Read the exit status without holding the child lock across a blocking wait. The reaper
    /// may need the same handle to end a host that closed its socket and then hung.
    pub fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        loop {
            if let Some(status) = self.process.child.lock().unwrap().child.try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A host that never sends anything, over a socket pair whose other end is `peer`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn silent(inbox: Inbox) -> (Self, Stream) {
        let (stream, peer) = Stream::pair().unwrap();
        let writer = Arc::new(Mutex::new(WriterState { stream: stream.try_clone().unwrap(), outgoing_id: 0, incoming_id: 0 }));
        let Inbox { shutdown, receiver: incoming } = inbox;
        spawn_reader(stream, writer.clone(), shutdown.0.sender.clone());
        // Windows has no sleep command: ping waits a second between its 61 echoes.
        let (program, args): (_, &[&str]) = if cfg!(windows) { ("ping", &["-n", "61", "127.0.0.1"]) } else { ("sleep", &["60"]) };
        let mut command = Command::new(program);
        command.args(args).stdout(std::process::Stdio::null());
        hide_console(&mut command);
        let (child, job) = BackgroundJob::spawn(&mut command).unwrap();
        (ExtensionHost { process: RunningHost::new(shutdown.0.id, child, job, None, writer, Duration::ZERO), incoming }, peer)
    }
}

#[cfg(all(test, unix))]
impl ExtensionHost {
    /// A host over `stream` whose process is `child`, started as `start` starts one.
    fn fake(child: Child, stream: Stream, inbox: Inbox, grace: Duration) -> Self {
        let writer = Arc::new(Mutex::new(WriterState { stream: stream.try_clone().unwrap(), outgoing_id: 0, incoming_id: 0 }));
        let Inbox { shutdown, receiver: incoming } = inbox;
        spawn_reader(stream, writer.clone(), shutdown.0.sender.clone());
        let lifetime = Some(HostLifetime::register().unwrap());
        ExtensionHost { process: RunningHost::new(shutdown.0.id, child, BackgroundJob {}, lifetime, writer, grace), incoming }
    }
}

impl Drop for ExtensionHost {
    fn drop(&mut self) {
        self.process.stop();
    }
}

fn send_regular(writer: &Mutex<WriterState>, data: Vec<u8>) {
    let mut writer = writer.lock().unwrap();
    writer.outgoing_id += 1;
    let frame = Frame { kind: FrameType::Regular, id: writer.outgoing_id, ack: writer.incoming_id, data };
    write_frame(&mut writer.stream, &frame);
}

fn spawn_reader(mut stream: Stream, writer: Arc<Mutex<WriterState>>, sender: Sender<Incoming>) {
    std::thread::Builder::new()
        .name("exthost-reader".into())
        .spawn(move || {
            let mut reader = FrameReader::default();
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                let n = match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                reader.push(&chunk[..n]);
                let mut received_regular = false;
                while let Ok(Some(frame)) = reader.next_frame() {
                    if frame.kind != FrameType::Regular {
                        continue;
                    }
                    let mut state = writer.lock().unwrap();
                    if frame.id != state.incoming_id + 1 {
                        continue;
                    }
                    state.incoming_id = frame.id;
                    drop(state);
                    received_regular = true;
                    if sender.send(Incoming::Message(frame.data)).is_err() {
                        return;
                    }
                }
                // Upstream acks within 2 s; on a local socket an immediate ack per read costs nothing.
                if received_regular {
                    let mut state = writer.lock().unwrap();
                    let ack = Frame { kind: FrameType::Ack, id: 0, ack: state.incoming_id, data: Vec::new() };
                    write_frame(&mut state.stream, &ack);
                }
            }
            let _ = sender.send(Incoming::Closed);
        })
        .expect("spawn exthost reader thread");
}

fn write_frame(stream: &mut Stream, frame: &Frame) {
    let mut bytes = Vec::with_capacity(frame::HEADER_LENGTH + frame.data.len());
    encode_frame(frame, &mut bytes);
    // A failed write means the host is gone; the reader thread reports Closed.
    let _ = stream.write_all(&bytes);
}

#[cfg(windows)]
fn accept_with_timeout(listener: &mut Listener, timeout: Duration, shutdown: &HostShutdown) -> anyhow::Result<Stream> {
    let deadline = Instant::now() + timeout;
    loop {
        anyhow::ensure!(!shutdown.is_closed() && !HOSTS.0.lock().unwrap().shutting_down, "extension hosts are shutting down");
        let left = deadline.saturating_duration_since(Instant::now());
        anyhow::ensure!(!left.is_zero(), "extension host did not connect within {timeout:?}");
        match listener.accept(Some(left.min(Duration::from_millis(50)))) {
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {}
            result => return Ok(result?),
        }
    }
}

#[cfg(unix)]
fn accept_with_timeout(listener: &mut Listener, timeout: Duration, shutdown: &HostShutdown) -> anyhow::Result<Stream> {
    listener.set_nonblocking(true)?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        anyhow::ensure!(!shutdown.is_closed() && !HOSTS.0.lock().unwrap().shutting_down, "extension hosts are shutting down");
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                return Ok(stream);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                anyhow::ensure!(std::time::Instant::now() < deadline, "extension host did not connect within {timeout:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn unique() -> u64 {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use std::io::BufRead;

    use super::*;

    /// Set in the copy of this test binary that plays the app: it starts a host and waits to be killed.
    const PARENT_ROLE: &str = "EXTHOST_TEST_PARENT_ROLE";

    /// The state letter of /proc/<pid>/stat, None once the process is gone.
    fn process_state(pid: u32) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(") ").and_then(|(_, rest)| rest.chars().next())
    }

    /// A host whose app is killed (Force Quit, the OOM killer) goes with it, even when its event loop never runs again
    /// to notice: a stuck host otherwise kept allocating, alone, until the OOM killer took it (rscode#562).
    #[test]
    fn a_host_dies_with_its_killed_parent() {
        assert!(setpriv().is_some(), "util-linux's setpriv is installed");
        if std::env::var_os(PARENT_ROLE).is_some() {
            let host = background_command("sleep").arg("60").spawn().unwrap();
            // setpriv arms the signal before it execs the host: a parent killed earlier leaves the host to its own poll.
            let exe = format!("/proc/{}/exe", host.id());
            while std::fs::read_link(&exe).is_ok_and(|exe| exe.file_name().is_some_and(|name| name == "setpriv")) {
                std::thread::sleep(Duration::from_millis(1));
            }
            println!("host pid {}", host.id());
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        let mut parent = Command::new(std::env::current_exe().unwrap())
            .args(["linux_tests::a_host_dies_with_its_killed_parent", "--exact", "--nocapture"])
            .env(PARENT_ROLE, "1")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let lines = std::io::BufReader::new(parent.stdout.take().unwrap()).lines();
        let host: u32 = lines.map_while(Result::ok).find_map(|line| line.strip_prefix("host pid ").map(str::to_owned)).expect("the parent started a host").parse().unwrap();
        parent.kill().unwrap();
        parent.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        // 'X': the process is dead and its /proc entry about to go.
        let running = |state: Option<char>| state.is_some_and(|state| !matches!(state, 'Z' | 'X'));
        while running(process_state(host)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let state = process_state(host);
        if running(state) {
            let _ = Command::new("kill").args(["-9", &host.to_string()]).status();
        }
        assert!(!running(state), "the host outlived its killed parent (state {state:?})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `bun --version` output and the gate the extension host start applies to it. The packaged app bundles
    /// 1.4.5; an older Bun on PATH (a development run) must be refused by name, not by a missing native module.
    #[test]
    fn bun_versions_at_least_1_4_5_are_supported() {
        for supported in ["1.4.5\n", "1.4.6", "1.5.0", "2.0.0", "1.4.5-canary.20240101"] {
            assert!(bun_supported(supported), "{supported:?}");
        }
        for unsupported in ["1.4.4", "1.4.0\n", "1.3.9", "0.9.0", "", "no version here"] {
            assert!(!bun_supported(unsupported), "{unsupported:?}");
        }
        assert_eq!(parse_version("1.42.7"), Some((1, 42, 7)));
    }

    /// rscode#1086: a Bun killed by SIGILL on a CPU older than its build falls back to a Node that runs, and names
    /// `--node` and Node's version when none does. A Bun that runs but is too old is still refused.
    #[cfg(unix)]
    #[test]
    fn a_bun_that_cannot_run_falls_back_to_node() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rscode-runtime-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let crashing_bun = script("bun-sigill", "kill -ILL $$");
        let old_bun = script("bun-old", "echo 1.3.0");
        let node = script("node", "echo v22.12.0");
        let node_22_11 = script("node-22-11", "echo v22.11.0");
        let old_node = script("node-old", "echo v20.0.0");
        let missing = dir.join("missing");
        let picked = pick_runtime(Runtime::Bun, &crashing_bun, &node);
        let rejected = pick_runtime(Runtime::Bun, &crashing_bun, &node_22_11);
        let no_node = pick_runtime(Runtime::Bun, &crashing_bun, &old_node).unwrap_err().to_string();
        let no_bun = pick_runtime(Runtime::Bun, &missing, &missing).unwrap_err().to_string();
        let too_old = pick_runtime(Runtime::Bun, &old_bun, &node).unwrap_err().to_string();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(picked.unwrap(), Runtime::Node);
        assert!(rejected.is_err(), "{rejected:?}");
        assert!(no_node.contains("--node") && no_node.contains("Node 22.12"), "{no_node}");
        assert!(no_bun.contains("--node"), "{no_bun}");
        assert!(too_old.contains("found 1.3.0") && !too_old.contains("--node"), "{too_old}");
        assert_eq!(pick_runtime(Runtime::Node, &missing, &missing).unwrap(), Runtime::Node);
    }

    #[test]
    fn a_missing_bun_reports_the_version_it_needs() {
        let exe = Path::new("bun-that-does-not-exist-42");
        let error = bun_version_error(exe).expect("no such executable");
        assert!(error.contains("1.4.5"), "{error}");
        assert!(error.contains("bun-that-does-not-exist-42"), "{error}");
    }

    /// A Mach-O in Contents/MacOS makes LaunchServices register bun as a second GUI app of the bundle and paint
    /// a second, bouncing Dock icon. The runtime must be found in Contents/Resources first; an older bundle that
    /// still keeps bun beside knoxcoder must keep working.
    #[test]
    fn a_bundled_runtime_is_found_in_resources_before_macos() {
        let exe = Path::new("/Applications/KnoxCoder.app/Contents/MacOS/knoxcoder");
        let paths = bundled_runtime_paths(exe, "bun");
        if cfg!(target_os = "macos") {
            assert_eq!(paths, vec![
                PathBuf::from("/Applications/KnoxCoder.app/Contents/Resources/bun"),
                PathBuf::from("/Applications/KnoxCoder.app/Contents/MacOS/bun"),
            ]);
        } else {
            assert_eq!(paths, vec![PathBuf::from("/Applications/KnoxCoder.app/Contents/MacOS/bun")]);
        }
    }

    /// The host inherits the app's working directory; a `.env` there must not reach process.env (Bun loads it by
    /// default, Node does not). Skipped when no supported Bun runs here.
    #[test]
    fn the_bun_host_does_not_load_a_dotenv_from_its_working_directory() {
        let exe = Runtime::Bun.executable();
        if let Some(error) = bun_version_error(&exe) {
            eprintln!("skipped: {error}");
            return;
        }
        let dir = std::env::temp_dir().join(format!("rscode-dotenv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".env"), "RSCODE_DOTENV_PROBE=leaked\n").unwrap();
        let output = Command::new(&exe)
            .args(Runtime::Bun.runtime_args())
            .args(["-e", "process.stdout.write(process.env.RSCODE_DOTENV_PROBE ?? 'absent')"])
            .current_dir(&dir)
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "absent");
    }

    #[test]
    fn proxy_name_tolerates_rpc_id_zero() {
        assert_eq!(proxy_name(0), "<unknown proxy>");
    }
}

#[cfg(all(test, unix))]
mod exit_tests;
