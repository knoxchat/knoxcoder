//! The disk file watcher: FSEvents through `notify` the way upstream's parcel watcher delivers it, events batched
//! for 75 ms (`FILE_CHANGES_HANDLER_DELAY`), coalesced by watcher.ts `EventCoalescer`, matched against each
//! watch's excludes, and reported with the path the watch was asked for (not its realpath, as `normalizePath`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use notify::event::{EventKind, ModifyKind};

use crate::glob::{self, Glob};
use notify::{PathOp, RecursiveMode};

/// `FileChangeType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeType {
    Updated = 0,
    Added = 1,
    Deleted = 2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub kind: ChangeType,
}

/// `EventCoalescer.processEvent` and `coalesce`: one event per path (keyed ignoring case, as on macOS), CREATE then
/// DELETE dropped, DELETE then CREATE turned into CHANGE, and no DELETE below a deleted folder.
pub fn coalesce(events: impl IntoIterator<Item = Change>) -> Vec<Change> {
    let mut coalesced: Vec<Option<Change>> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for event in events {
        // Linux tells `a` from `A`, as in upstream's `toKey`.
        let key = event.path.to_string_lossy();
        let key = if cfg!(target_os = "linux") { key.into_owned() } else { key.to_lowercase() };
        let Some(&index) = by_key.get(&key) else {
            by_key.insert(key, coalesced.len());
            coalesced.push(Some(event));
            continue;
        };
        let existing = coalesced[index].as_mut().expect("a mapped event is kept");
        let renamed_case = existing.path != event.path && event.kind != ChangeType::Updated;
        match (existing.kind, event.kind) {
            _ if renamed_case => {
                by_key.insert(key, coalesced.len());
                coalesced.push(Some(event));
            }
            (ChangeType::Added, ChangeType::Deleted) => {
                coalesced[index] = None;
                by_key.remove(&key);
            }
            (ChangeType::Deleted, ChangeType::Added) => existing.kind = ChangeType::Updated,
            (ChangeType::Added, ChangeType::Updated) => {}
            (_, kind) => existing.kind = kind,
        }
    }
    let events: Vec<Change> = coalesced.into_iter().flatten().collect();
    let mut deleted: Vec<&Change> = events.iter().filter(|event| event.kind == ChangeType::Deleted).collect();
    deleted.sort_by_key(|event| event.path.as_os_str().len());
    let mut deleted_roots: Vec<&Path> = Vec::new();
    for event in deleted {
        if !deleted_roots.iter().any(|root| event.path.starts_with(root)) {
            deleted_roots.push(&event.path);
        }
    }
    let kept_deletes: HashSet<&Path> = deleted_roots.into_iter().collect();
    let mut result: Vec<Change> = events.iter().filter(|event| event.kind == ChangeType::Deleted && kept_deletes.contains(event.path.as_path())).cloned().collect();
    result.extend(events.iter().filter(|event| event.kind != ChangeType::Deleted).cloned());
    result
}

#[derive(Clone)]
struct Watch {
    root: PathBuf,
    real_root: PathBuf,
    recursive: bool,
    excludes: Vec<Glob>,
    /// `excludes` as they were asked for.
    patterns: Vec<String>,
    /// Whether the FSEvents stream has the path; a path below a recursive watch's gets its events from that one.
    registered: bool,
    /// The watch failed (baseWatcher.ts `onDidWatchFail`, `suspendWatchRequest`): `poll_suspended` watches it again
    /// once its path is created.
    suspended: bool,
    /// Whether the poller last found the path missing: a suspended watch resumes when it goes from missing to found,
    /// as baseWatcher.ts `doMonitorWithNodeJS`, so a path that exists and cannot be watched waits to be created again.
    missing: bool,
    /// inotify's limit ended its walk: some of its folders have no watch. Set before the walk releases notify, so that
    /// `Registrar::unwatch` finds it after it gave slots back.
    cut_short: Arc<AtomicBool>,
}

impl Watch {
    /// Takes the state `start` left the watch in.
    fn set(&mut self, started: Started) {
        self.registered = started == Started::Registered;
        self.suspended = started.is_suspended();
        self.missing = started == Started::Suspended { missing: true };
        // Its walk starts over.
        self.cut_short.store(false, Ordering::Relaxed);
    }

    /// Whether another watch can rely on it: parcelWatcher.ts `subscribe` skips one that has failed, as ENOSPC makes it.
    fn delivers(&self) -> bool {
        self.registered && self.recursive && !self.cut_short.load(Ordering::Relaxed)
    }

    /// The event path below `root`, or `None` when the watch does not cover it.
    fn relative(&self, path: &Path) -> Option<PathBuf> {
        let relative = path.strip_prefix(&self.real_root).or_else(|_| path.strip_prefix(&self.root)).ok()?;
        if !self.recursive && relative.components().count() > 1 {
            return None;
        }
        Some(relative.to_path_buf())
    }

    /// The event path as seen below `root`, or `None` when the watch does not cover it.
    fn covers(&self, path: &Path) -> Option<PathBuf> {
        let relative = self.relative(path)?;
        let relative_path = relative.to_string_lossy();
        if !relative_path.is_empty() && self.excludes.iter().any(|exclude| exclude.is_match(&relative_path)) {
            return None;
        }
        // nodejsWatcherLib.ts `requestResource`: the watched path itself as requested; `join("")` appends a separator.
        Some(if relative_path.is_empty() { self.root.clone() } else { self.root.join(relative) })
    }

    /// As `covers`, for a folder: an exclude of what is inside it keeps it out too (`**/build/**` and `build/`), as
    /// parcel's ignore prunes the folder itself.
    fn covers_folder(&self, path: &Path) -> Option<PathBuf> {
        let relative = self.relative(path)?;
        if is_excluded_folder(&self.excludes, &relative.to_string_lossy()) {
            return None;
        }
        Some(if relative.as_os_str().is_empty() { self.root.clone() } else { self.root.join(relative) })
    }

    /// Whether the watch reaches `path`: it does not go below a folder its excludes keep out.
    fn reaches(&self, path: &Path) -> bool {
        self.relative(path).is_some_and(|relative| relative.ancestors().all(|folder| !is_excluded_folder(&self.excludes, &folder.to_string_lossy())))
    }
}

/// Whether `excludes` keep a folder out: the pattern matches its path or what is inside it (`**/build/**` matches
/// `build/`), as parcel's ignore prunes a folder it matches.
fn is_excluded_folder(excludes: &[Glob], relative: &str) -> bool {
    !relative.is_empty() && excludes.iter().any(|exclude| exclude.is_match(relative) || exclude.is_match(&format!("{relative}/")))
}

/// A folder a walk enters: a symbolic link to one is not.
fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|metadata| metadata.is_dir())
}

/// Whether a watch walks the tree itself, one folder at a time: Linux keeps one inotify watch per folder, so notify's
/// recursive walk would spend one on every folder the excludes match (issue 301). Elsewhere a recursive watch is one
/// stream per root (FSEvents, ReadDirectoryChangesW), and an excluded folder costs nothing.
fn one_folder_at_a_time(recursive: bool, excludes: &[Glob]) -> bool {
    recursive && !excludes.is_empty() && cfg!(target_os = "linux")
}

/// notify's watcher; `notify::NullWatcher` while a restart has released the failed one and not made the next.
type Backend = Box<dyn notify::Watcher + Send>;

type Callback = Mutex<Option<Box<dyn Fn(Vec<Change>) + Send>>>;
type OnChanges = Arc<Callback>;

/// `fs.watchFile`'s default interval, which baseWatcher.ts `suspendedWatchRequestPollingInterval` uses.
const SUSPENDED_POLL: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_millis(5007) };

/// The error of a watch, for the crates that report it without depending on notify.
pub use notify::{Error as WatchError, ErrorKind as WatchErrorKind};

/// fileService.ts `onDidWatchError`: what a watcher of the window reports its errors to. Called on any thread under
/// the watcher's locks: it must not block or call back into the watcher.
pub type OnError = Arc<dyn Fn(&WatchError) + Send + Sync>;

/// fileService.ts `onDidFilesChange` of a window: the changes its workspace watcher (workspaceWatcher.ts) reports, for
/// every part of the window that hears them. Upstream the extension host takes them from there
/// (mainThreadFileSystemEventService.ts forwards `onDidFilesChange` as `$onFileEvent`) instead of watching the
/// workspace again; a second recursive watch of each folder doubled inotify's watches and events.
#[derive(Clone, Default)]
pub struct FileChanges(Arc<Mutex<Subscribers>>);

type Subscriber = Arc<dyn Fn(&[Change]) + Send + Sync>;

#[derive(Default)]
struct Subscribers {
    next: u64,
    listeners: Vec<(u64, Subscriber)>,
    workspace: Weak<Mutex<HashMap<u64, Watch>>>,
}

impl FileChanges {
    /// Associate the window's live recursive watches with the batches it publishes. Neither side owns the other.
    pub fn set_workspace_watcher(&self, watcher: &Watcher) {
        self.0.lock().unwrap().workspace = Arc::downgrade(&watcher.watches);
        if let Some(target) = watcher.restart_target.get() {
            let _ = target.workspace_changes.set(Arc::downgrade(&self.0));
        }
        self.publish(&[]);
    }

    /// `listener` hears every later `publish` until the subscription drops. An empty batch signals that coverage
    /// may have changed (a workspace watcher starts, stops or recovers). It runs on the publisher's thread, the
    /// watcher's: it must not block or call back into the watcher.
    pub fn subscribe(&self, listener: impl Fn(&[Change]) + Send + Sync + 'static) -> FileChangesSubscription {
        let mut subscribers = self.0.lock().unwrap();
        subscribers.next += 1;
        let id = subscribers.next;
        subscribers.listeners.push((id, Arc::new(listener)));
        FileChangesSubscription { changes: Arc::downgrade(&self.0), id }
    }

    pub fn publish(&self, changes: &[Change]) {
        // Called outside the lock: a listener may subscribe or drop a subscription.
        let listeners: Vec<Subscriber> = self.0.lock().unwrap().listeners.iter().map(|(_, listener)| listener.clone()).collect();
        for listener in listeners {
            listener(changes);
        }
    }
}

/// Ends its `FileChanges::subscribe` when dropped.
pub struct FileChangesSubscription {
    changes: Weak<Mutex<Subscribers>>,
    id: u64,
}

impl FileChangesSubscription {
    /// parcelWatcher.ts `subscribe`: only reuse a live registration that delivers this exact path. In particular,
    /// the workspace folder list alone cannot say whether a watch failed, filtered the file or followed a link.
    pub fn covers_file(&self, path: &Path) -> bool {
        let Some(changes) = self.changes.upgrade() else { return false };
        let Some(watches) = changes.lock().unwrap().workspace.upgrade() else { return false };
        let Ok(real) = std::fs::canonicalize(path) else { return false };
        if !real.is_file() {
            return false;
        }
        watches.lock().unwrap().values().any(|watch| watch.delivers() && watch.covers(&real).as_deref() == Some(path))
    }

    /// baseWatcher.ts `doMonitorWithExistingWatcher` and nodejsWatcherLib.ts `doWatchWithExistingWatcher`:
    /// whether a live recursive workspace watch already delivers events for an uncorrelated flat watch on `path`
    /// (a regular file, an existing directory whose direct children are not excluded, or a missing path whose
    /// nearest existing ancestor is a directory under the watch and which is not excluded).
    pub fn covers_flat(&self, path: &Path) -> bool {
        let Some(changes) = self.changes.upgrade() else { return false };
        let Some(watches) = changes.lock().unwrap().workspace.upgrade() else { return false };
        let (resolved, check_children) = match std::fs::canonicalize(path) {
            Ok(real) if real.is_file() => (real, false),
            Ok(real) if real.is_dir() => (real, true),
            Ok(_) => return false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A broken symlink exists on disk and may point outside the workspace.
                if std::fs::symlink_metadata(path).is_ok() {
                    return false;
                }
                let Some(resolved) = resolve_missing_path(path) else { return false };
                (resolved, true)
            }
            Err(_) => return false,
        };
        let child_probe = check_children.then(|| resolved.join("\0"));
        watches.lock().unwrap().values().any(|watch| {
            watch.delivers()
                && watch.covers(&resolved).as_deref() == Some(path)
                && child_probe.as_ref().is_none_or(|probe| watch.covers(probe).is_some())
        })
    }
}

/// Resolves a missing path by canonicalizing its nearest existing directory ancestor and reattaching the missing
/// suffix. Returns `None` if an intermediate component is a broken symlink, cannot be stat'ed (other than `NotFound`),
/// or if the nearest existing ancestor is not a directory.
fn resolve_missing_path(path: &Path) -> Option<PathBuf> {
    let mut suffix = Vec::new();
    let mut current = path;
    loop {
        let name = current.file_name()?;
        suffix.push(name);
        current = current.parent()?;
        match std::fs::canonicalize(current) {
            Ok(real_ancestor) => {
                if !real_ancestor.is_dir() {
                    return None;
                }
                let mut resolved = real_ancestor;
                for component in suffix.into_iter().rev() {
                    resolved.push(component);
                }
                return Some(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if std::fs::symlink_metadata(current).is_ok() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

impl Drop for FileChangesSubscription {
    fn drop(&mut self) {
        if let Some(changes) = self.changes.upgrade() {
            changes.lock().unwrap().listeners.retain(|(id, _)| *id != self.id);
        }
    }
}

/// Watches folders and files by id; every batch of changes any watch covers goes to the callback, on the watcher's thread.
pub struct Watcher {
    fs_events: Arc<Mutex<Backend>>,
    watches: Arc<Mutex<HashMap<u64, Watch>>>,
    on_changes: OnChanges,
    errors: Arc<Errors>,
    /// The roots of the recursive watches, by id, apart from `watches`: the event handler reads them while `unwatch`
    /// holds `watches` and waits for notify's thread.
    recursive_roots: Arc<RecursiveRoots>,
    /// What notify's handler restarts after an unexpected error (`Handler::watcher`), set once the watcher exists.
    restart_target: Arc<OnceLock<Polled>>,
    /// The thread `queue_watch` and `queue_unwatch` hand their requests to, started by the first.
    queue: Option<Sender<Queued>>,
    pending: VecDeque<Queued>,
    /// The queued requests the queue thread has not finished.
    unfinished: Arc<AtomicUsize>,
}

/// A request for the watcher's queue thread, run in the order it was queued.
enum Queued {
    Watch { id: u64, path: PathBuf, recursive: bool, excludes: Vec<String> },
    Unwatch(Vec<u64>),
    /// Answered once every request queued before it has run.
    Flush(Sender<()>),
}

/// What `watch` and `unwatch` change, shared with the queue thread.
#[derive(Clone)]
struct Registrar {
    fs_events: Arc<Mutex<Backend>>,
    watches: Arc<Mutex<HashMap<u64, Watch>>>,
    on_changes: OnChanges,
    errors: Arc<Errors>,
    recursive_roots: Arc<RecursiveRoots>,
    restart_target: Arc<OnceLock<Polled>>,
}

/// A recursive watch's requested root and its realpath: notify names paths below the one it was given, as
/// `Watch::covers` matches both.
type RecursiveRoots = Mutex<HashMap<u64, (PathBuf, PathBuf)>>;

type Errors = Mutex<ErrorReport>;

#[derive(Default)]
struct ErrorReport {
    on_error: Option<OnError>,
    /// The watcher is dropped, and a walk still running for it ends.
    dropped: bool,
    /// parcelWatcher.ts `enospcErrorLogged`.
    limit_reported: bool,
    /// An error without a path, the whole backend's: notify's inotify loop reports a failing read on every turn.
    backend_error_reported: bool,
    /// Some watch failed, so a change can stay unheard from then on.
    failed: bool,
    /// The walks under way (`Walk`).
    walks: usize,
    /// The events notify handed over so far, those that say events were lost (`Flag::Rescan`) too, and the walks ended.
    heard: u64,
}

/// A walk of `watch_folders`: a change in a folder it has not reached stays unheard, so `folder_watch` is `None` until
/// it ends, and not equal to one from before it.
struct Walk<'a>(&'a Errors);

impl<'a> Walk<'a> {
    fn start(errors: &'a Errors) -> Self {
        errors.lock().unwrap().walks += 1;
        Walk(errors)
    }
}

impl Drop for Walk<'_> {
    fn drop(&mut self) {
        let mut errors = self.0.lock().unwrap();
        errors.walks -= 1;
        errors.heard += 1;
    }
}

/// A recursive watch that hears every change below its folder but those its `excludes` match. Two are equal when it is
/// the same watch and nothing changed between them.
#[derive(Clone, Debug, PartialEq)]
pub struct FolderWatch {
    pub excludes: Vec<String>,
    id: u64,
    heard: u64,
}

/// The callback and the error handler are dropped here, not on the watcher's thread: a channel sender in them, dropped
/// there, would drop or wake the GPUI foreground task that receives from it off the main thread.
impl Drop for Watcher {
    fn drop(&mut self) {
        self.on_changes.lock().unwrap().take();
        let on_error = {
            let mut errors = self.errors.lock().unwrap();
            errors.dropped = true;
            errors.on_error.take()
        };
        drop(on_error);
        if let Some(target) = self.restart_target.get() {
            target.coverage_changed(true);
        }
    }
}

impl Watcher {
    pub fn new(on_changes: impl Fn(Vec<Change>) + Send + 'static) -> notify::Result<Watcher> {
        let (sender, receiver) = channel::<Change>();
        let watches: Arc<Mutex<HashMap<u64, Watch>>> = Arc::default();
        let errors: Arc<Errors> = Arc::default();
        let recursive_roots: Arc<RecursiveRoots> = Arc::default();
        let restart_target: Arc<OnceLock<Polled>> = Arc::default();
        let handler = Handler { sender, errors: errors.clone(), recursive_roots: recursive_roots.clone(), restarts: Arc::default(), backend: 0, restart_target: restart_target.clone() };
        let fs_events = Arc::new(Mutex::new(notify_backend(handler)?));
        let batch_watches = watches.clone();
        let on_changes: OnChanges = Arc::new(Mutex::new(Some(Box::new(on_changes))));
        let batch_on_changes = on_changes.clone();
        let watcher = Watcher { fs_events, watches, on_changes, errors, recursive_roots, restart_target, queue: None, pending: VecDeque::new(), unfinished: Arc::default() };
        let polled = watcher.polled();
        let _ = watcher.restart_target.set(polled.clone());
        std::thread::Builder::new().name("file-watcher".into()).spawn(move || deliver_batches(&receiver, &batch_watches, &batch_on_changes, &polled))?;
        Ok(watcher)
    }

    /// fileService.ts `onDidWatchError`: the errors `watch` returns, those met when `unwatch` or the poller registers a
    /// watch again, and those notify meets later; `report` passes a repeated one once.
    pub fn on_error(&self, on_error: OnError) {
        self.errors.lock().unwrap().on_error = Some(on_error);
    }

    pub fn error_handler(&self) -> Option<OnError> {
        self.errors.lock().unwrap().on_error.clone()
    }

    /// `excludes` are glob patterns relative to `path` (`files.watcherExclude`, `IWatchOptions.excludes`). A watch that
    /// fails is kept, suspended, and its error goes to `on_error` (fileService.ts `watch` does not fail either).
    ///
    /// A recursive watch returns once notify has a watch on every folder below `path`: on Linux, one inotify watch per
    /// folder, which takes seconds in a large tree and does not end in a mount that does not answer. `queue_watch` does
    /// not wait for it.
    pub fn watch(&mut self, id: u64, path: &Path, recursive: bool, excludes: &[String]) -> notify::Result<()> {
        self.registrar().watch(id, path, recursive, excludes)
    }

    /// `watch` on the watcher's queue thread, after the requests queued before it. Upstream's watcher runs in a
    /// process of its own and the window does not wait for it (diskFileSystemProvider.ts `watch`): a change made
    /// before the watch has its folder is missed, as upstream misses it. Its errors go to `on_error`.
    pub fn queue_watch(&mut self, id: u64, path: PathBuf, recursive: bool, excludes: Vec<String>) {
        self.send(Queued::Watch { id, path, recursive, excludes });
    }

    /// `unwatch` on the queue thread, after the requests queued before it.
    pub fn queue_unwatch(&mut self, id: u64) {
        self.queue_unwatch_all(vec![id]);
    }

    /// `queue_unwatch` of watches that end together: the end of one does not start another one it covered.
    pub fn queue_unwatch_all(&mut self, ids: Vec<u64>) {
        self.send(Queued::Unwatch(ids));
    }

    /// Whether a queued request still runs or waits: without end behind a walk in a mount that does not answer.
    pub fn is_busy(&self) -> bool {
        self.unfinished.load(Ordering::SeqCst) > 0
    }

    fn send(&mut self, request: Queued) {
        self.send_with(request, Self::start_queue);
    }

    fn start_queue(&self) -> std::io::Result<Sender<Queued>> {
        let (queue, requests) = channel();
        let (registrar, unfinished) = (self.registrar(), self.unfinished.clone());
        std::thread::Builder::new().name("file-watcher-queue".into()).spawn(move || run_queue(&requests, &registrar, &unfinished))?;
        Ok(queue)
    }

    fn send_with(&mut self, request: Queued, mut start: impl FnMut(&Self) -> std::io::Result<Sender<Queued>>) {
        self.unfinished.fetch_add(1, Ordering::SeqCst);
        // Retry once. If the OS still refuses a worker, keep the requests in order for the next
        // call. A synchronous fallback could walk a whole workspace on the main thread.
        let mut next = if self.pending.is_empty() {
            request
        } else {
            self.pending.push_back(request);
            self.pending.pop_front().unwrap()
        };
        for _ in 0..2 {
            let queue = match self.queue.take().map(Ok).unwrap_or_else(|| start(self)) {
                Ok(queue) => queue,
                Err(error) => {
                    self.queue_error(error);
                    continue;
                }
            };
            loop {
                if let Err(error) = queue.send(next) {
                    next = error.0;
                    self.queue_error(std::io::Error::other("worker disconnected"));
                    break;
                }
                let Some(request) = self.pending.pop_front() else {
                    self.queue = Some(queue);
                    return;
                };
                next = request;
            }
        }
        self.pending.push_front(next);
    }

    fn queue_error(&self, error: std::io::Error) {
        let error = unexpected(notify::Error::generic(&format!("File watcher queue: {error}")));
        eprintln!("[File Watcher] {error}");
        report(&self.errors, &error);
    }

    /// Waits until the requests queued so far have run.
    fn flush(&self) {
        let Some(queue) = &self.queue else { return };
        let (done, ran) = channel();
        if queue.send(Queued::Flush(done)).is_ok() {
            let _ = ran.recv();
        }
    }

    /// The requested paths of the watches, in no order, once the queued requests have run.
    pub fn roots(&self) -> Vec<PathBuf> {
        self.flush();
        self.watches.lock().unwrap().values().map(|watch| watch.root.clone()).collect()
    }

    /// The recursive watch of `folder` itself while it has every folder below and no watch of this watcher failed. Never
    /// waits: `None` too while another thread holds the watches.
    pub fn folder_watch(&self, folder: &Path) -> Option<FolderWatch> {
        let watches = self.watches.try_lock().ok()?;
        let (id, watch) = watches.iter().find(|(_, watch)| watch.registered && watch.recursive && watch.root == folder)?;
        let errors = self.errors.lock().unwrap();
        (!errors.failed && errors.walks == 0).then(|| FolderWatch { excludes: watch.patterns.clone(), id: *id, heard: errors.heard })
    }

    pub fn unwatch(&mut self, id: u64) {
        self.registrar().unwatch(&[id]);
    }

    fn registrar(&self) -> Registrar {
        Registrar { fs_events: self.fs_events.clone(), watches: self.watches.clone(), on_changes: self.on_changes.clone(), errors: self.errors.clone(), recursive_roots: self.recursive_roots.clone(), restart_target: self.restart_target.clone() }
    }

    fn polled(&self) -> Polled {
        self.registrar().polled()
    }
}

/// The queue thread: it ends with the watcher, and a request queued before the watcher went is dropped, so a
/// replaced workspace watcher does not go on walking its folders.
fn run_queue(requests: &Receiver<Queued>, registrar: &Registrar, unfinished: &AtomicUsize) {
    while let Ok(request) = requests.recv() {
        let dropped = registrar.on_changes.lock().unwrap().is_none();
        match request {
            Queued::Flush(done) => {
                let _ = done.send(());
                continue;
            }
            _ if dropped => {}
            Queued::Watch { id, path, recursive, excludes } => {
                if let Err(error) = registrar.watch(id, &path, recursive, &excludes) {
                    eprintln!("[File Watcher] {}: {error}", path.display());
                }
            }
            Queued::Unwatch(ids) => registrar.unwatch(&ids),
        }
        unfinished.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Registrar {
    fn watch(&self, id: u64, path: &Path, recursive: bool, excludes: &[String]) -> notify::Result<()> {
        // parcelWatcher.ts `removeDuplicateRequests`: "path is ignored entirely".
        if recursive && excludes.iter().any(|pattern| pattern == "**") {
            return Ok(());
        }
        let patterns = excludes.to_vec();
        // parseWatcherPatterns: relative to the watched path, ignoring case but on Linux.
        // What is below an excluded path too, as parcel's ignore: the watch of a link can report a change there.
        let below = excludes.iter().map(|pattern| pattern.trim_end_matches('/')).filter(|pattern| !pattern.is_empty() && !pattern.ends_with("/**")).map(|pattern| format!("{pattern}/**"));
        let excludes: Vec<Glob> = excludes.iter().cloned().chain(below).map(|pattern| glob::parse(&pattern, glob::Options { ignore_case: !cfg!(target_os = "linux"), ..glob::Options::default() })).collect();
        let real_root = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        // nodejsWatcherLib.ts `doWatchWithExistingWatcher`: notify restarts its one FSEvents stream, resolving every
        // path again, on each watch, so a language server watching thousands of files kept a core busy (issue 116).
        let mut watches = self.watches.lock().unwrap();
        // Every recursive watch, before notify watches: a covered or suspended one may be registered later.
        if recursive {
            self.recursive_roots.lock().unwrap().insert(id, (path.to_path_buf(), real_root.clone()));
        }
        let started = start(&mut self.fs_events.lock().unwrap(), &watches, path, &real_root, recursive, &excludes, &self.errors);
        let mut watch = Watch { root: path.to_path_buf(), real_root, recursive, excludes, patterns, registered: false, suspended: false, missing: false, cut_short: Arc::default() };
        watch.set(started);
        watches.insert(id, watch);
        // POLLER is locked before a watcher's watches, never after.
        drop(watches);
        watch_folders(&self.watches, &self.fs_events, &self.errors, id, None);
        if recursive && started == Started::Registered {
            self.polled().coverage_changed(false);
        }
        if started.is_suspended() {
            poll_suspended(self.polled())?;
        }
        Ok(())
    }

    fn unwatch(&self, ids: &[u64]) {
        let mut watches = self.watches.lock().unwrap();
        // Under `watches`: `resume_appeared` inserts the root again while it holds them.
        self.recursive_roots.lock().unwrap().retain(|id, _| !ids.contains(id));
        let removed: Vec<Watch> = ids.iter().filter_map(|id| watches.remove(id)).filter(|watch| watch.registered).collect();
        drop(watches);
        if removed.is_empty() {
            return;
        }
        for watch in &removed {
            unwatch_folders(&self.watches, &self.fs_events, watch);
        }
        self.start_uncovered(removed.iter().any(|watch| watch.recursive));
    }

    /// Starts the watches that ended ones covered, `recursive` when one of those was.
    fn start_uncovered(&self, recursive: bool) {
        // The watches below their paths get their own place in the stream.
        let mut watches = self.watches.lock().unwrap();
        let mut fs_events = self.fs_events.lock().unwrap();
        // A recursive one also gives inotify slots back, for the folders the limit refused.
        let mut uncovered: Vec<u64> = watches.iter().filter(|(_, other)| !other.registered && (!other.suspended || recursive && !other.missing)).map(|(id, _)| *id).collect();
        uncovered.sort_by_key(|id| watches[id].real_root.as_os_str().len());
        let mut suspended = false;
        for &id in &uncovered {
            let other = &watches[&id];
            let started = start(&mut fs_events, &watches, &other.root.clone(), &other.real_root.clone(), other.recursive, &other.excludes, &self.errors);
            // One whose path is gone meanwhile is suspended, as parcelWatcher.ts `removeDuplicateRequests` and
            // nodejsWatcherLib.ts `watch` suspend a request they cannot stat.
            watches.get_mut(&id).expect("listed above").set(started);
            suspended |= started.is_suspended();
        }
        if recursive {
            uncovered.extend(watches.iter().filter(|(_, other)| other.cut_short.swap(false, Ordering::Relaxed)).map(|(id, _)| *id));
        }
        drop(fs_events);
        drop(watches);
        for id in uncovered {
            watch_folders(&self.watches, &self.fs_events, &self.errors, id, None);
        }
        if recursive {
            self.polled().coverage_changed(false);
        }
        if suspended && let Err(error) = poll_suspended(self.polled()) {
            eprintln!("[File Watcher] {error}");
        }
    }

    fn polled(&self) -> Polled {
        if let Some(target) = self.restart_target.get() {
            return target.clone();
        }
        Polled {
            watches: Arc::downgrade(&self.watches),
            workspace_changes: Arc::default(),
            fs_events: Arc::downgrade(&self.fs_events),
            on_changes: Arc::downgrade(&self.on_changes),
            errors: Arc::downgrade(&self.errors),
            recursive_roots: Arc::downgrade(&self.recursive_roots),
        }
    }
}

/// A watcher with suspended watches, held weakly so a dropped watcher leaves the poller.
#[derive(Clone)]
struct Polled {
    watches: Weak<Mutex<HashMap<u64, Watch>>>,
    workspace_changes: Arc<OnceLock<Weak<Mutex<Subscribers>>>>,
    fs_events: Weak<Mutex<Backend>>,
    on_changes: Weak<Callback>,
    errors: Weak<Errors>,
    recursive_roots: Weak<RecursiveRoots>,
}

impl Polled {
    fn registrar(&self) -> Option<Registrar> {
        Some(Registrar {
            fs_events: self.fs_events.upgrade()?,
            watches: self.watches.upgrade()?,
            on_changes: self.on_changes.upgrade()?,
            errors: self.errors.upgrade()?,
            recursive_roots: self.recursive_roots.upgrade()?,
            restart_target: Arc::new(OnceLock::from(self.clone())),
        })
    }

    fn coverage_changed(&self, dropped: bool) {
        let Some(changes) = self.workspace_changes.get().and_then(Weak::upgrade) else { return };
        if dropped {
            let mut subscribers = changes.lock().unwrap();
            // A replacement may have already taken over the window's stream.
            if !subscribers.workspace.ptr_eq(&self.watches) {
                return;
            }
            subscribers.workspace = Weak::new();
        }
        FileChanges(changes).publish(&[]);
    }
}

/// One thread polls the suspended watches of every watcher, as long as one has any.
struct Poller {
    watchers: Vec<Polled>,
    running: bool,
}

static POLLER: Mutex<Poller> = Mutex::new(Poller { watchers: Vec::new(), running: false });

fn poll_suspended(polled: Polled) -> std::io::Result<()> {
    let mut poller = POLLER.lock().unwrap();
    if !poller.watchers.iter().any(|other| other.watches.ptr_eq(&polled.watches)) {
        poller.watchers.push(polled);
    }
    if !poller.running {
        std::thread::Builder::new().name("file-watcher-poll".into()).spawn(run_poller)?;
        poller.running = true;
    }
    Ok(())
}

fn run_poller() {
    loop {
        std::thread::sleep(SUSPENDED_POLL);
        let mut poller = POLLER.lock().unwrap();
        poller.watchers.retain(resume_appeared);
        if poller.watchers.is_empty() {
            poller.running = false;
            return;
        }
    }
}

/// baseWatcher.ts `doMonitorWithNodeJS` and `onMonitoredPathAdded`: a suspended path that is created is reported
/// added and watched again, its errors reported as `watch`'s are (baseWatcher.ts `resumeWatchRequest` goes through
/// `doWatch`). Returns whether the watcher is alive and still has
/// suspended watches.
fn resume_appeared(polled: &Polled) -> bool {
    let (Some(watches), Some(fs_events), Some(on_changes), Some(errors), Some(recursive_roots)) =
        (polled.watches.upgrade(), polled.fs_events.upgrade(), polled.on_changes.upgrade(), polled.errors.upgrade(), polled.recursive_roots.upgrade())
    else {
        return false;
    };
    let mut locked = watches.lock().unwrap();
    let mut appeared = Vec::new();
    for (id, watch) in locked.iter_mut().filter(|(_, watch)| watch.suspended) {
        let missing = std::fs::metadata(&watch.root).is_err();
        if watch.missing && !missing {
            appeared.push(*id);
        }
        watch.missing = missing;
    }
    appeared.sort_by_key(|id| locked[id].root.as_os_str().len());
    let mut added = Vec::new();
    let mut restored_coverage = false;
    for &id in &appeared {
        // A path a registered recursive watch covers now: that watch has delivered its `Added`, but not when it covers
        // only the target of a link.
        let started = restart_watch(&mut fs_events.lock().unwrap(), &mut locked, id, &errors, &recursive_roots);
        restored_coverage |= started == Started::Registered && locked[&id].recursive;
        if started != Started::Covered || !covered_by_recursive(&locked, &locked[&id].root) {
            added.push(Change { path: locked[&id].root.clone(), kind: ChangeType::Added });
        }
    }
    let polling = locked.values().any(|watch| watch.suspended);
    drop(locked);
    for id in appeared {
        watch_folders(&watches, &fs_events, &errors, id, None);
    }
    if restored_coverage {
        polled.coverage_changed(false);
    }
    if !added.is_empty()
        && let Some(on_changes) = &*on_changes.lock().unwrap()
    {
        on_changes(added);
    }
    polling
}

/// Starts a watch again with its path resolved again: baseWatcher.ts `resumeWatchRequest`, and watcher.ts `restart`.
fn restart_watch(fs_events: &mut Backend, watches: &mut HashMap<u64, Watch>, id: u64, errors: &Errors, recursive_roots: &RecursiveRoots) -> Started {
    let watch = &watches[&id];
    let (root, recursive, excludes) = (watch.root.clone(), watch.recursive, watch.excludes.clone());
    let real_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let started = start(fs_events, watches, &root, &real_root, recursive, &excludes, errors);
    if recursive {
        recursive_roots.lock().unwrap().insert(id, (root, real_root.clone()));
    }
    let watch = watches.get_mut(&id).expect("listed above");
    watch.real_root = real_root;
    watch.set(started);
    started
}

/// parcelWatcher.ts `onWatchedPathDeleted`: a watch whose own path is deleted is suspended until the path is back.
/// `removed_links` gets that of a symbolic link as it was: its target can still be there, for `Registrar::start_uncovered`.
fn suspend_deleted_root(watches: &mut HashMap<u64, Watch>, path: &Path, fs_events: &Weak<Mutex<Backend>>, removed_links: &mut Vec<Watch>) -> bool {
    // One that another watch covers goes on reporting the target below a removed link.
    let is_covered_link = |watch: &Watch| watch.recursive && !watch.registered && !watch.suspended && watch.root != watch.real_root && watch.root == path;
    let is_root = |watch: &Watch| watch.registered && (watch.real_root == path || watch.root == path) || is_covered_link(watch);
    if !watches.values().any(is_root) || !matches!(path.try_exists(), Ok(false)) {
        return false;
    }
    let mut suspended = false;
    for watch in watches.values_mut().filter(|watch| is_root(watch)) {
        if watch.registered && let Some(fs_events) = fs_events.upgrade() {
            let _ = fs_events.lock().unwrap().unwatch(&watch.root);
        }
        if watch.root == path && watch.root != watch.real_root {
            if watch.registered {
                removed_links.push(watch.clone());
            }
            watch.real_root = watch.root.clone();
        }
        watch.registered = false;
        watch.suspended = true;
        watch.missing = true;
        suspended = true;
    }
    suspended
}

/// parcelWatcher.ts `startWatching`: a recursive subscription that fails is `onUnexpectedError`; a path that is not a
/// folder it can stat is not (`isPathValid` fails the watch first, and baseWatcher.ts watches it until it is).
fn failed_watch(error: notify::Error, path: &Path, recursive: bool) -> notify::Error {
    if recursive && path.is_dir() { unexpected(error) } else { error }
}

/// Where `start` left a watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Started {
    Registered,
    /// A registered recursive watch has the path.
    Covered,
    /// `missing`: the path could not be stat'ed.
    Suspended { missing: bool },
}

impl Started {
    fn is_suspended(self) -> bool {
        matches!(self, Started::Suspended { .. })
    }
}

/// A request as parcelWatcher.ts and nodejsWatcherLib.ts start it; one that fails is suspended (baseWatcher.ts
/// `onDidWatchFail`).
fn start(fs_events: &mut Backend, watches: &HashMap<u64, Watch>, root: &Path, real_root: &Path, recursive: bool, excludes: &[Glob], errors: &Errors) -> Started {
    let metadata = match std::fs::metadata(root) {
        Ok(metadata) => metadata,
        Err(error) => {
            let not_found = error.kind() == std::io::ErrorKind::NotFound;
            // nodejsWatcherLib.ts `watch` logs a stat error other than ENOENT; parcelWatcher.ts only traces a path
            // `isPathValid` cannot stat, and a covered request whose lstat fails (`removeDuplicateRequests`).
            if !recursive && !not_found {
                let error = notify::Error::io(error).add_path(root.into());
                eprintln!("[File Watcher] {}: {error}", root.display());
                report(errors, &error);
            }
            // baseWatcher.ts `doMonitorWithExistingWatcher`: the covering recursive watch reports its creation, no poll.
            // A missing path has no realpath, so its requested path is matched too (`/var` is `/private/var` on macOS).
            // A recursive one is suspended and polled: it can come back as a symbolic link, which that watch does not enter.
            if not_found && !recursive && (covered_by_recursive(watches, real_root) || covered_by_recursive(watches, root)) {
                return Started::Covered;
            }
            return Started::Suspended { missing: true };
        }
    };
    if covered_by_recursive(watches, real_root) {
        return Started::Covered;
    }
    // parcelWatcher.ts `isPathValid`: a recursive watch of a file.
    if recursive && !metadata.is_dir() {
        return Started::Suspended { missing: false };
    }
    match register(fs_events, root, recursive, excludes, errors) {
        Ok(()) => Started::Registered,
        Err(error) => {
            eprintln!("[File Watcher] {}: {error}", root.display());
            Started::Suspended { missing: false }
        }
    }
}

/// The most folders one request to notify holds: its thread answers each request, and other requests wait for it.
const FOLDER_BATCH: usize = 256;

/// parcelWatcher.ts's inotify backend: `start` watched the root of a filtered recursive watch flat, and this watches
/// every folder below `from` (the root when `None`) that the excludes keep, so an excluded folder and its tree take no
/// watch (issue 301). Does nothing for any other watch. A watch limit stops the walk, as notify's walk does
/// (`WalkFailure::Abort`); another folder's failure is reported and the walk goes on. Returns whether the watch is newly
/// cut short: it no longer `delivers`.
///
/// The caller holds none of the watcher's locks: the walk takes seconds in a large tree and does not end in a mount
/// that does not answer, and the extension host's session waits for `watches` in `covers_flat`.
fn watch_folders(watches: &Mutex<HashMap<u64, Watch>>, fs_events: &Mutex<Backend>, errors: &Errors, id: u64, from: Option<&Path>) -> bool {
    let (root, excludes, cut_short) = match watches.lock().unwrap().get(&id) {
        Some(watch) if watch.registered && one_folder_at_a_time(watch.recursive, &watch.excludes) => (watch.root.clone(), watch.excludes.clone(), watch.cut_short.clone()),
        _ => return false,
    };
    let _walk = Walk::start(errors);
    let mut found = Vec::new();
    let mut watched = vec![from.unwrap_or(&root).to_path_buf()];
    while !(watched.is_empty() && found.is_empty()) {
        for dir in watched {
            if errors.lock().unwrap().dropped {
                return false;
            }
            let unreadable = |error| report(errors, &failed_watch(notify::Error::io(error).add_path(dir.clone()), &dir, true));
            let Ok(entries) = std::fs::read_dir(&dir).map_err(unreadable) else { continue };
            for entry in entries {
                let Ok(entry) = entry.map_err(unreadable) else { continue };
                if !entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
                    continue;
                }
                let path = entry.path();
                let Ok(relative) = path.strip_prefix(&root) else { continue };
                if !is_excluded_folder(&excludes, &relative.to_string_lossy()) {
                    found.push(path);
                }
            }
        }
        watched = found.split_off(found.len().saturating_sub(FOLDER_BATCH));
        let mut fs_events = {
            let watches = watches.lock().unwrap();
            if !watches.get(&id).is_some_and(|watch| watch.registered) {
                return false;
            }
            // notify walks below the root of an unfiltered one. One that walks its folders here can exclude some that
            // this one keeps.
            watched.retain(|path| !watches.values().any(|watch| watch.registered && watch.recursive && !one_folder_at_a_time(watch.recursive, &watch.excludes) && watch.root == *path));
            // Locked before `watches` is released, so that `unwatch_folders` of this watch finds this batch.
            fs_events.lock().unwrap()
        };
        if !watch_flat(&mut fs_events, &mut watched, errors) {
            return !cut_short.swap(true, Ordering::Relaxed);
        }
    }
    false
}

/// Watches `folders` flat, all in one request: notify's thread answers each request, and one per folder took most of a
/// walk. Leaves those it could watch in `folders`; returns false once the watch limit is reached.
fn watch_flat(fs_events: &mut Backend, folders: &mut Vec<PathBuf>, errors: &Errors) -> bool {
    let mut ops: Vec<PathOp> = folders.iter().map(PathOp::watch_non_recursive).collect();
    while let Err(failed) = fs_events.update_paths(ops) {
        let Some(origin) = failed.origin else {
            report(errors, &unexpected(failed.source));
            return false;
        };
        let path = origin.into_path();
        let error = failed_watch(failed.source, &path, true);
        report(errors, &error);
        if is_watch_limit(&error) {
            return false;
        }
        folders.retain(|folder| *folder != path);
        ops = failed.remaining;
    }
    true
}

/// Watches a folder created below a filtered recursive watch, and the folders below it that its excludes keep:
/// notify adds nothing to a flat watch's new folder (issue 301). Returns whether a watch is newly cut short.
fn watch_created_folder(watches: &Mutex<HashMap<u64, Watch>>, fs_events: &Mutex<Backend>, path: &Path, errors: &Errors) -> bool {
    if !is_folder(path) {
        return false;
    }
    let (covering, mut backend) = {
        let watches = watches.lock().unwrap();
        if watches.values().any(|watch| watch.registered && watch.root == path) {
            return false;
        }
        let covering = watches.iter().filter(|(_, watch)| watch.registered && one_folder_at_a_time(watch.recursive, &watch.excludes) && watch.covers_folder(path).is_some());
        let covering: Vec<(u64, Arc<AtomicBool>)> = covering.map(|(id, watch)| (*id, watch.cut_short.clone())).collect();
        if covering.is_empty() {
            return false;
        }
        // Before `watches` is released, as in `watch_folders`.
        (covering, fs_events.lock().unwrap())
    };
    let mut created = vec![path.to_path_buf()];
    let mut newly_cut_short = false;
    if !watch_flat(&mut backend, &mut created, errors) {
        for (_, cut_short) in covering {
            newly_cut_short |= !cut_short.swap(true, Ordering::Relaxed);
        }
        return newly_cut_short;
    }
    drop(backend);
    if created.is_empty() {
        return false;
    }
    // Each one walks it: they can exclude different folders.
    for (id, _) in covering {
        newly_cut_short |= watch_folders(watches, fs_events, errors, id, Some(path));
    }
    newly_cut_short
}

/// Removes the registrations of a watch that has left `watches`: its root, and for a filtered recursive watch the
/// folders below it that notify still has (issue 301). Those another watch needs stay.
///
/// The caller holds none of the watcher's locks: a large tree takes seconds, and the extension host's session waits for
/// `watches` in `covers_flat`.
fn unwatch_folders(watches: &Mutex<HashMap<u64, Watch>>, fs_events: &Mutex<Backend>, removed: &Watch) {
    let mut folders = vec![removed.root.clone()];
    if one_folder_at_a_time(removed.recursive, &removed.excludes) {
        let watched = fs_events.lock().unwrap().watched_paths().unwrap_or_default();
        folders.extend(watched.into_iter().map(|watched| watched.path).filter(|path| *path != removed.root && path.starts_with(&removed.root)));
    }
    while !folders.is_empty() {
        let mut batch = folders.split_off(folders.len().saturating_sub(FOLDER_BATCH));
        let mut fs_events = {
            let watches = watches.lock().unwrap();
            // By the real path: another walk has not entered this one's root through a symbolic link.
            let real = |path: &Path| path.strip_prefix(&removed.root).map_or_else(|_| path.into(), |below| removed.real_root.join(below));
            let walked = |watch: &Watch, path: &Path| {
                one_folder_at_a_time(watch.recursive, &watch.excludes) && watch.covers_folder(&real(path)).as_deref() == Some(path) && watch.reaches(&real(path))
            };
            batch.retain(|path| !watches.values().any(|watch| watch.registered && (watch.root == *path || walked(watch, path))));
            // Locked before `watches` is released, so that a watch started meanwhile adds its folders after this batch.
            fs_events.lock().unwrap()
        };
        let mut ops: Vec<PathOp> = batch.into_iter().map(PathOp::unwatch).collect();
        // A folder deleted meanwhile has no watch left.
        while let Err(notify::UpdatePathsError { origin: Some(_), remaining, .. }) = fs_events.update_paths(ops) {
            ops = remaining;
        }
    }
}

/// parcelWatcher.ts `onUnexpectedError`: the watch limit becomes its `Inotify limit reached (ENOSPC)`, any other error
/// of the backend is tagged `(EUNKNOWN)` for workspaceWatcher.ts.
fn unexpected(mut error: notify::Error) -> notify::Error {
    // Taken before the message: `Display` of an error with paths appends them.
    let paths = std::mem::take(&mut error.paths);
    if is_watch_limit(&error) {
        return notify::Error::generic(RECURSIVE_WATCH_LIMIT).set_paths(paths);
    }
    notify::Error::generic(&format!("Unexpected error: {error} (EUNKNOWN)")).set_paths(paths)
}

/// parcelWatcher.ts `onUnexpectedError`'s message for the watch limit of a recursive watch.
pub const RECURSIVE_WATCH_LIMIT: &str = "Inotify limit reached (ENOSPC)";

/// parcelWatcher.ts `enospcErrorLogged`: the recursive watcher reports the watch limit once; nodejsWatcherLib.ts reports
/// a flat watch's each time.
pub fn is_recursive_watch_limit(error: &WatchError) -> bool {
    matches!(&error.kind, notify::ErrorKind::Generic(message) if message == RECURSIVE_WATCH_LIMIT)
}

/// workspaceWatcher.ts `msg.indexOf('EUNKNOWN') >= 0`.
pub fn is_unexpected(error: &WatchError) -> bool {
    matches!(&error.kind, notify::ErrorKind::Generic(message) if message.contains("(EUNKNOWN)"))
}

/// workspaceWatcher.ts `msg.indexOf('ENOSPC') >= 0`: notify reports inotify's ENOSPC as `MaxFilesWatch`, an io error
/// (`StorageFull`) elsewhere.
pub fn is_watch_limit(error: &WatchError) -> bool {
    match &error.kind {
        notify::ErrorKind::MaxFilesWatch => true,
        notify::ErrorKind::Generic(_) => is_recursive_watch_limit(error),
        notify::ErrorKind::Io(error) => error.kind() == std::io::ErrorKind::StorageFull,
        _ => false,
    }
}

/// Returns false for a recursive watch's limit after the first: notify reports it once per batch of folders created
/// past the limit, parcelWatcher.ts once (`enospcErrorLogged`).
fn report(errors: &Errors, error: &notify::Error) -> bool {
    let mut errors = errors.lock().unwrap();
    // A folder deleted before it got its watch has no changes to miss.
    let is_gone = matches!(&error.kind, notify::ErrorKind::PathNotFound) || matches!(&error.kind, notify::ErrorKind::Io(error) if error.kind() == std::io::ErrorKind::NotFound);
    errors.failed |= !is_gone;
    if is_recursive_watch_limit(error) && std::mem::replace(&mut errors.limit_reported, true) {
        return false;
    }
    if let Some(on_error) = &errors.on_error {
        on_error(error);
    }
    true
}

/// notify's watch of `root`, flat for a watch whose folders `watch_folders` adds; a failure is tagged as
/// parcelWatcher.ts `startWatching` does and reported (fileService.ts `onDidWatchError` hears the returned errors too).
fn register(fs_events: &mut Backend, root: &Path, recursive: bool, excludes: &[Glob], errors: &Errors) -> notify::Result<()> {
    let mode = if recursive && !one_folder_at_a_time(recursive, excludes) { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
    let Err(error) = fs_events.watch(root, mode) else { return Ok(()) };
    let error = failed_watch(error, root, recursive);
    report(errors, &error);
    Err(error)
}

/// Parcel's inotify walk uses `lstat` and does not descend into symbolic links (`InotifyBackend.cc`,
/// parcel-bundler/watcher#76). notify follows them unless this is off, so a Wine `dosdevices/z:` link to `/`
/// is watched as the whole disk, including `/proc` symlink loops. The path the watch was asked for is still
/// followed when that path is itself a link. FSEvents ignores the flag.
///
/// It is told only the events the handler takes: creations, removals and modifications, as
/// parcel's inotify backend watches (`IN_CREATE`, `IN_DELETE`, `IN_MODIFY`, `IN_ATTRIB`, the moves and the root's own
/// deletion and move), never an open or a close. notify's default also asks inotify for every open and every close
/// after a write (`Access` events, which `Handler` drops): a `git status` in a watched workspace opened every folder
/// and many files below it, hundreds of events that woke notify's thread for nothing.
fn notify_backend(handler: impl notify::EventHandler) -> notify::Result<Backend> {
    let config = notify::Config::default().with_follow_symlinks(false).with_event_kinds(notify::EventKindMask::CORE);
    let watcher = <notify::RecommendedWatcher as notify::Watcher>::new(handler, config)?;
    Ok(Box::new(watcher))
}

fn covered_by_recursive(watches: &HashMap<u64, Watch>, real_path: &Path) -> bool {
    watches.values().any(|watch| watch.registered && watch.recursive && watch.reaches(real_path))
}

/// watcher.ts `AbstractWatcherClient.MAX_RESTARTS`.
const MAX_RESTARTS: usize = 5;

/// notify's event handler, and what it needs to restart the watcher (watcher.ts `AbstractWatcherClient`).
#[derive(Clone)]
struct Handler {
    sender: Sender<Change>,
    errors: Arc<Errors>,
    recursive_roots: Arc<RecursiveRoots>,
    /// `restartCounter`, over every backend the watcher had; one past `MAX_RESTARTS` once it gave up.
    restarts: Arc<AtomicUsize>,
    /// The restarts before this handler's backend was made.
    backend: usize,
    /// The watcher to restart, set once `Watcher::new` made it.
    restart_target: Arc<OnceLock<Polled>>,
}

impl notify::EventHandler for Handler {
    fn handle_event(&mut self, event: notify::Result<notify::Event>) {
        // notify's inotify loop repeats a failing read every turn, also in a backend a restart has replaced.
        if let Err(error) = &event
            && error.paths.is_empty()
            && self.backend != self.restarts.load(Ordering::SeqCst)
        {
            return;
        }
        if let Some(error) = forward(event, &self.sender, &self.errors, &self.recursive_roots) {
            self.restart_after(&error);
        }
    }
}

impl Handler {
    /// watcher.ts `onError`: a restart, up to `MAX_RESTARTS` times.
    fn restart_after(&self, error: &str) {
        let restarts = self.restarts.fetch_add(1, Ordering::SeqCst) + 1;
        if restarts > MAX_RESTARTS {
            return eprintln!("[File Watcher] gave up attempting to restart watcher after unexpected error: {error}");
        }
        eprintln!("[File Watcher] restarting watcher after unexpected error: {error}");
        let handler = Handler { backend: restarts, ..self.clone() };
        // Off notify's thread, which `unwatch` waits for while it holds the watches.
        if let Err(error) = std::thread::Builder::new().name("file-watcher-restart".into()).spawn(move || handler.restart()) {
            eprintln!("[File Watcher] {error}");
        }
    }

    /// watcher.ts `restart`: a new backend (`init`), then every watch again (`watch(requests)`), the suspended ones too.
    fn restart(&self) {
        let Some(polled) = self.restart_target.get() else { return };
        let (Some(watches), Some(fs_events)) = (polled.watches.upgrade(), polled.fs_events.upgrade()) else { return };
        // `init` disposes the failed watcher before it creates the next (`MutableDisposable.value`): the next may need
        // the inotify instance the failed one holds. notify's drop only asks its thread to stop, so no lock waits. No
        // watch is registered meanwhile, so none is taken as covered by the failed one.
        {
            let mut watches = watches.lock().unwrap();
            drop(std::mem::replace(&mut *fs_events.lock().unwrap(), Box::new(notify::NullWatcher)));
            for watch in watches.values_mut() {
                watch.registered = false;
            }
        }
        // notify closes the failed one's inotify instance on its own thread, once that thread sees the drop. No lock
        // is held meanwhile: a watch made against the `NullWatcher` is started again below with the rest.
        let deadline = Instant::now() + Duration::from_secs(1);
        let next: Backend = loop {
            match notify_backend(self.clone()) {
                Ok(backend) => break backend,
                Err(error) if is_out_of_handles(&error) && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                Err(error) => {
                    polled.coverage_changed(false);
                    return eprintln!("[File Watcher] {error}");
                }
            }
        };
        let mut locked = watches.lock().unwrap();
        let mut backend = fs_events.lock().unwrap();
        *backend = next;
        // Also those started against the `NullWatcher` meanwhile.
        for watch in locked.values_mut() {
            watch.registered = false;
        }
        let mut ids: Vec<u64> = locked.keys().copied().collect();
        ids.sort_by_key(|id| locked[id].real_root.as_os_str().len());
        let mut suspended = false;
        for &id in &ids {
            suspended |= restart_watch(&mut backend, &mut locked, id, &self.errors, &self.recursive_roots).is_suspended();
        }
        drop(backend);
        drop(locked);
        for id in ids {
            watch_folders(&watches, &fs_events, &self.errors, id, None);
        }
        polled.coverage_changed(false);
        if suspended {
            if let Err(error) = poll_suspended(polled.clone()) {
                eprintln!("[File Watcher] {error}");
            }
        }
    }
}

/// watcher.ts `canRestart`: not for an error of one request (it stays failed), nor for the system running out of
/// watches or handles (ENOSPC, EMFILE), which needs the system changed first.
fn can_restart(error: &notify::Error) -> bool {
    error.paths.is_empty() && !is_watch_limit(error) && !is_out_of_handles(error)
}

/// watcher.ts `canRestart` `error.indexOf('EMFILE')`.
fn is_out_of_handles(error: &notify::Error) -> bool {
    match &error.kind {
        #[cfg(unix)]
        notify::ErrorKind::Io(error) => error.raw_os_error() == Some(libc::EMFILE),
        notify::ErrorKind::Generic(message) => message.contains("EMFILE"),
        _ => false,
    }
}

/// parcel's FSEvents handling: a create, remove or rename is an add when the path exists afterwards, else a delete.
/// Returns the message of an error that restarts the watcher (watcher.ts `onError`).
fn forward(event: notify::Result<notify::Event>, sender: &Sender<Change>, errors: &Errors, recursive_roots: &RecursiveRoots) -> Option<String> {
    let event = match event {
        Ok(event) => event,
        Err(error) => {
            let repeated = error.paths.is_empty() && std::mem::replace(&mut errors.lock().unwrap().backend_error_reported, true);
            // parcelWatcher.ts `onUnexpectedError` is the recursive watcher's; nodejsWatcherLib.ts only logs the error
            // of a flat watch. An error without a path is the backend's, every watch's.
            let roots = recursive_roots.lock().unwrap();
            let below = |path: &PathBuf| roots.values().any(|(root, real_root)| path.starts_with(root) || path.starts_with(real_root));
            // notify's inotify backend hands the handler the limit only from a recursive watch's walk of a new folder
            // (`add_watch_by_event`), also below the folders a failed recursive watch's walk kept.
            let recursive = matches!(error.kind, notify::ErrorKind::MaxFilesWatch) || (!roots.is_empty() && (error.paths.is_empty() || error.paths.iter().any(below)));
            drop(roots);
            // watcher.ts `onError` hears the recursive watcher's errors (nodejsWatcher.ts has no `onDidError`); a
            // restarted backend's error restarts it again but is not reported again.
            let restart = (recursive && can_restart(&error)).then(|| error.to_string());
            if repeated {
                return restart;
            }
            let error = if recursive { unexpected(error) } else { error };
            if report(errors, &error) {
                eprintln!("[File Watcher] {error}");
            }
            return restart;
        }
    };
    errors.lock().unwrap().heard += 1;
    for path in event.paths {
        let kind = match event.kind {
            EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_)) => match path.symlink_metadata().is_ok() {
                true => ChangeType::Added,
                false => ChangeType::Deleted,
            },
            EventKind::Modify(_) => ChangeType::Updated,
            _ => continue,
        };
        let _ = sender.send(Change { path, kind });
    }
    None
}

fn deliver_batches(receiver: &Receiver<Change>, watches: &Mutex<HashMap<u64, Watch>>, on_changes: &OnChanges, polled: &Polled) {
    const DELAY: Duration = Duration::from_millis(75);
    while let Ok(first) = receiver.recv() {
        let mut batch = vec![first];
        let deadline = Instant::now() + DELAY;
        loop {
            match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(change) => batch.push(change),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let mut covered = Vec::new();
        let mut deleted_roots: Vec<PathBuf> = Vec::new();
        let mut removed_links = Vec::new();
        let mut created_folders = Vec::new();
        {
            let mut watches = watches.lock().unwrap();
            // notify names a change below the link it was given; the watches of the target know it by its real path.
            let links: Vec<(PathBuf, PathBuf)> = watches.values().filter(|watch| watch.registered && watch.root != watch.real_root).map(|watch| (watch.root.clone(), watch.real_root.clone())).collect();
            for mut change in batch {
                if suspend_deleted_root(&mut watches, &change.path, &polled.fs_events, &mut removed_links) {
                    deleted_roots.push(change.path.clone());
                }
                // FSEvents follows a deleted root's removal with a metadata change of it, which would coalesce to a change.
                if deleted_roots.contains(&change.path) {
                    change.kind = ChangeType::Deleted;
                }
                // A filtered recursive watch adds nothing to a new folder by itself: its watches are flat (issue 301).
                if change.kind == ChangeType::Added
                    && watches.values().any(|watch| watch.registered && one_folder_at_a_time(watch.recursive, &watch.excludes) && watch.covers_folder(&change.path).is_some())
                    && is_folder(&change.path)
                {
                    created_folders.push(change.path.clone());
                }
                // Each watch by its own root, as upstream keeps the watch of a symbolic link apart (parcelWatcher.ts
                // `removeDuplicateRequests`).
                let link_itself = |link: &Path, target: &Path| change.path == link && (change.kind != ChangeType::Deleted || target.exists());
                let real = links.iter().filter(|(link, target)| !link_itself(link, target)).filter_map(|(link, target)| Some(target.join(change.path.strip_prefix(link).ok()?)));
                let mut paths: Vec<PathBuf> = Vec::new();
                for path in std::iter::once(change.path.clone()).chain(real) {
                    for path in watches.values().filter_map(|watch| watch.covers(&path)) {
                        if !paths.contains(&path) {
                            paths.push(path);
                        }
                    }
                }
                covered.extend(paths.into_iter().map(|path| Change { path, kind: change.kind }));
            }
        }
        if !created_folders.is_empty()
            && let Some(fs_events) = polled.fs_events.upgrade()
            && let Some(errors) = polled.errors.upgrade()
        {
            let mut newly_cut_short = false;
            for path in created_folders {
                newly_cut_short |= watch_created_folder(watches, &fs_events, &path, &errors);
            }
            if newly_cut_short {
                polled.coverage_changed(false);
            }
        }
        if !removed_links.is_empty()
            && let Some(registrar) = polled.registrar()
        {
            // Before the poller finds a new link at the path: the folders below both have the same names in notify.
            for link in &removed_links {
                unwatch_folders(&registrar.watches, &registrar.fs_events, link);
            }
            let recursive = removed_links.iter().any(|link| link.recursive);
            // On its own thread: the walk of a large target would hold up the changes of every other folder.
            let started = std::thread::Builder::new().name("file-watcher-uncovered".into()).spawn(move || registrar.start_uncovered(recursive));
            if let Err(error) = started {
                eprintln!("[File Watcher] {error}");
            }
        }
        if !deleted_roots.is_empty() {
            polled.coverage_changed(false);
            if let Err(error) = poll_suspended(polled.clone()) {
                eprintln!("[File Watcher] {error}");
            }
        }
        let changes = coalesce(covered);
        if !changes.is_empty()
            && let Some(on_changes) = &*on_changes.lock().unwrap()
        {
            on_changes(changes);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;
    use ChangeType::*;
    use notify::EventHandler as _;

    fn change(path: &str, kind: ChangeType) -> Change {
        Change { path: PathBuf::from(path), kind }
    }

    /// A handler for `watcher`'s first backend, as `Watcher::new` gives notify, sending its changes to `sender`.
    fn handler_of(watcher: &Watcher, sender: Sender<Change>) -> Handler {
        Handler { sender, errors: watcher.errors.clone(), recursive_roots: watcher.recursive_roots.clone(), restarts: Arc::default(), backend: 0, restart_target: watcher.restart_target.clone() }
    }

    /// A file read in a watched folder raises nothing in notify's backend; a write still does.
    #[test]
    fn the_backend_hears_writes_not_reads() {
        let dir = std::env::temp_dir().join(format!("rscode-watch-reads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("read.txt");
        std::fs::write(&file, "content").unwrap();
        let (sender, receiver) = channel::<notify::Result<notify::Event>>();
        let mut backend = notify_backend(sender).unwrap();
        backend.watch(&dir, RecursiveMode::Recursive).unwrap();
        let _ = std::fs::read_dir(&dir).unwrap().count();
        let _ = std::fs::read_to_string(&file).unwrap();
        let written = dir.join("written.txt");
        std::fs::write(&written, "new").unwrap();
        // FSEvents can still report creation of the directory and read.txt. Only the new file
        // marks the end of the read check, and an access event before it fails the test.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut heard_write = false;
        while let Ok(event) = receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            let event = event.unwrap();
            assert!(!event.kind.is_access(), "unexpected access event: {event:?}");
            if (event.kind.is_create() || event.kind.is_modify()) && event.paths.iter().any(|path| path.ends_with("written.txt")) {
                heard_write = true;
                break;
            }
        }
        drop(backend);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(heard_write, "no change reported for {written:?}");
    }

    /// rscode#881: FSEvents takes paths decomposed (NFD), so a folder under 1024 bytes whose decomposed path is longer makes
    /// `FSEventStreamCreate` return NULL after it already released the stream context. The watch fails, the app does not crash.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_path_too_long_for_fsevents_fails_the_watch() {
        let component = "한".repeat(80);
        let root = std::env::temp_dir().join(format!("rscode-watch-nfd-{}", std::process::id()));
        let dir = root.join(&component).join(&component).join(&component);
        std::fs::create_dir_all(&dir).unwrap();
        let (sender, _receiver) = channel::<notify::Result<notify::Event>>();
        let mut backend = notify_backend(sender).unwrap();
        let watched = backend.watch(&dir, RecursiveMode::Recursive);
        drop(backend);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(matches!(watched, Err(notify::Error { kind: notify::ErrorKind::WatchStartFailed, .. })), "{watched:?}");
    }

    #[test]
    fn the_watch_limit_is_enospc() {
        assert!(is_watch_limit(&notify::Error::new(notify::ErrorKind::MaxFilesWatch)));
        assert!(is_watch_limit(&notify::Error::io(std::io::Error::from(std::io::ErrorKind::StorageFull))));
        assert!(!is_watch_limit(&notify::Error::path_not_found()));
        // parcelWatcher.ts `onUnexpectedError`: a recursive watch's limit is still the limit, reported once.
        let recursive = unexpected(notify::Error::new(notify::ErrorKind::MaxFilesWatch));
        assert!(is_watch_limit(&recursive) && is_recursive_watch_limit(&recursive) && !is_unexpected(&recursive));
        assert!(!is_recursive_watch_limit(&notify::Error::new(notify::ErrorKind::MaxFilesWatch)), "a flat watch's");
    }

    #[test]
    fn a_watch_that_fails_reaches_on_error() {
        let (errors, seen) = channel();
        let (sender, batches) = channel();
        let mut watcher = Watcher::new(move |batch| sender.send(batch).unwrap()).unwrap();
        watcher.on_error(Arc::new(move |error: &notify::Error| errors.send(error.to_string()).unwrap()));
        // nodejsWatcherLib.ts `watch`: a path it cannot stat (a NUL byte) is logged and suspended, a missing one only
        // suspended; parcelWatcher.ts `isPathValid` only traces either.
        assert!(watcher.watch(1, Path::new("/nonexistent/fol\0der"), false, &[]).is_ok());
        assert!(watcher.watch(2, Path::new("/nonexistent/folder"), false, &[]).is_ok());
        assert!(watcher.watch(3, Path::new("/nonexistent/fol\0der"), true, &[]).is_ok());
        // parcelWatcher.ts `isPathValid`: a recursive watch of a file.
        let file = std::env::temp_dir().join(format!("files-watch-file-{}", std::process::id()));
        std::fs::write(&file, "").unwrap();
        assert!(watcher.watch(4, &file, true, &[]).is_ok());
        // It exists, so the poller does not take it as created (baseWatcher.ts `doMonitorWithNodeJS`).
        std::thread::sleep(SUSPENDED_POLL * 4);
        assert_eq!(batches.try_iter().flatten().collect::<Vec<_>>(), []);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(seen.try_iter().count(), 1);
        assert!(watcher.watches.lock().unwrap().values().all(|watch| watch.suspended));
    }

    /// The watch limit for real, through the handler `Watcher::new` gives notify: a folder created below a recursive
    /// watch once the limit is reached. Run again inside a user namespace (`unshare -r`), whose
    /// `/proc/sys/user/max_inotify_watches` the test may lower without touching the machine's; skipped where
    /// unprivileged user namespaces are off.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_created_past_the_watch_limit_reaches_on_error() {
        in_a_user_namespace("a_folder_created_past_the_watch_limit_reaches_on_error_in_a_user_namespace");
    }

    /// Runs the ignored test `name` of this module under `unshare -r`, whose `/proc/sys/user` inotify limits it may
    /// lower without touching the machine's; skipped where unprivileged user namespaces are off.
    #[cfg(target_os = "linux")]
    fn in_a_user_namespace(name: &str) {
        if !std::process::Command::new("unshare").args(["-r", "true"]).status().is_ok_and(|status| status.success()) {
            return eprintln!("skipped: no unprivileged user namespace");
        }
        let output = std::process::Command::new("unshare")
            .arg("-r")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", &format!("watcher::tests::{name}"), "--ignored"])
            .env(UNSHARED, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run by a_folder_created_past_the_watch_limit_reaches_on_error inside a user namespace"]
    fn a_folder_created_past_the_watch_limit_reaches_on_error_in_a_user_namespace() {
        assert!(std::env::var_os(UNSHARED).is_some(), "run only by the test above: it would lower the limit of this user namespace");
        let dir = std::env::temp_dir().join(format!("files-watch-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (errors, seen) = channel();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.on_error(Arc::new(move |error: &notify::Error| _ = errors.send(is_watch_limit(error))));
        watcher.watch(1, &dir, true, &[]).unwrap();
        std::fs::write("/proc/sys/user/max_inotify_watches", "1").unwrap();
        std::fs::create_dir(dir.join("new")).unwrap();
        let limit = seen.recv_timeout(Duration::from_secs(5));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(limit, Ok(true));
    }

    /// A watch that the recursive one covered, whose path is gone once that one ends, is suspended without an error
    /// and watched once the path is back (parcelWatcher.ts `removeDuplicateRequests`, baseWatcher.ts `onDidWatchFail`).
    #[test]
    fn a_covered_watch_whose_path_is_gone_after_unwatch_is_suspended() {
        let dir = std::env::temp_dir().join(format!("files-unwatch-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let (errors, seen) = channel();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| drop(sender.send(changes))).unwrap();
        watcher.on_error(Arc::new(move |error: &notify::Error| errors.send(error.to_string()).unwrap()));
        watcher.watch(1, &dir, true, &[]).unwrap();
        watcher.watch(2, &dir.join("sub"), false, &[]).unwrap();
        // Only the covered folder goes, so the recursive root is not suspended before `unwatch`.
        std::fs::remove_dir(dir.join("sub")).unwrap();
        watcher.unwatch(1);
        assert_eq!(seen.try_iter().collect::<Vec<_>>(), Vec::<String>::new());
        assert!(watcher.watches.lock().unwrap()[&2].suspended);
        std::fs::create_dir(dir.join("sub")).unwrap();
        let wanted = change(dir.join("sub").to_str().unwrap(), Added);
        let mut changes = Vec::new();
        while !changes.contains(&wanted)
            && let Ok(batch) = receiver.recv_timeout(Duration::from_secs(3))
        {
            changes.extend(batch);
        }
        assert!(changes.contains(&wanted), "{changes:?}");
        assert!(watcher.watches.lock().unwrap()[&2].registered);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// baseWatcher.ts `doMonitorWithExistingWatcher`: a watch below a recursive one whose path does not exist is left to
    /// that watch, not polled. Its creation is reported once, by the recursive watch.
    #[test]
    fn a_missing_path_below_a_recursive_watch_is_covered() {
        let dir = std::env::temp_dir().join(format!("files-watch-covered-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (sender, batches) = channel();
        let mut watcher = Watcher::new(move |batch| sender.send(batch).unwrap()).unwrap();
        watcher.watch(1, &dir, true, &[]).unwrap();
        watcher.watch(2, &dir.join("later.txt"), false, &[]).unwrap();
        let (suspended, registered) = { let watches = watcher.watches.lock().unwrap(); (watches[&2].suspended, watches[&2].registered) };
        assert!(!suspended && !registered, "covered by the recursive watch");
        // FSEvents can report a file twice that is made just after its stream started.
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(dir.join("later.txt"), "").unwrap();
        let added = Change { path: dir.join("later.txt"), kind: ChangeType::Added };
        let mut changes = Vec::new();
        // It took FSEvents up to 2.8 s to report the file.
        while !changes.contains(&added)
            && let Ok(batch) = batches.recv_timeout(Duration::from_secs(5))
        {
            changes.extend(batch);
        }
        // Past the event batching.
        std::thread::sleep(Duration::from_millis(500));
        changes.extend(batches.try_iter().flatten());
        assert_eq!(changes.iter().filter(|change| **change == added).count(), 1, "{changes:?}");
        drop(watcher);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `files.watcherInclude` with links (rscode#1644): into another watched folder, whose watch hears the change too, two
    /// into one folder the excludes keep out, as pnpm makes them, and one that is not there yet.
    #[cfg(unix)]
    #[test]
    fn a_watched_link_and_the_watch_of_its_target_both_report() {
        use std::os::unix::fs::symlink;

        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("files-watched-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (packages, modules, store) = (dir.join("packages/lib"), dir.join("node_modules"), dir.join("node_modules/.pnpm/dep"));
        for folder in [&packages, &store] {
            std::fs::create_dir_all(folder).unwrap();
        }
        symlink(&packages, modules.join("lib")).unwrap();
        symlink(&store, modules.join("dep")).unwrap();
        symlink(&store, modules.join("same")).unwrap();
        let excludes = vec!["**/node_modules/**".to_owned()];
        let (dep, same, lib, later) = (modules.join("dep"), modules.join("same"), modules.join("lib"), dir.join("later"));
        // The one watched first is the one notify watches.
        for (name, roots) in [("folder-first", [&dir, &lib, &dep, &same, &later]), ("link-first", [&lib, &dir, &dep, &same, &later])] {
            let (sender, batches) = channel();
            let mut watcher = Watcher::new(move |batch| sender.send(batch).unwrap()).unwrap();
            for (id, root) in (0..).zip(roots) {
                watcher.watch(id, root, true, &excludes).unwrap();
            }
            assert!(watcher.watches.lock().unwrap()[&4].suspended, "a missing link waits until it is there");
            std::fs::write(packages.join(name), "").unwrap();
            std::fs::write(store.join(name), "").unwrap();
            let mut missing: HashSet<PathBuf> = [packages.join(name), lib.join(name), dep.join(name), same.join(name)].into();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !missing.is_empty()
                && let Ok(batch) = batches.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                for change in batch {
                    missing.remove(&change.path);
                }
            }
            assert!(missing.is_empty(), "{name}: not reported: {missing:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// baseWatcher.ts `onMonitoredPathAdded`: a link whose target is watched already is still reported added, when the
    /// watch above it excludes the link.
    #[cfg(unix)]
    #[test]
    fn a_link_that_appears_is_reported_though_its_target_is_watched() {
        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("files-link-appears-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (target, link) = (dir.join("lib"), dir.join("node_modules/lib"));
        for folder in [&target, &dir.join("node_modules")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let (sender, batches) = channel();
        let mut watcher = Watcher::new(move |batch| drop(sender.send(batch))).unwrap();
        for (id, root) in [(0, &dir), (1, &link)] {
            watcher.watch(id, root, true, &["**/node_modules/**".to_owned()]).unwrap();
        }
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let added = Change { path: link, kind: ChangeType::Added };
        let deadline = Instant::now() + Duration::from_secs(5);
        let reported = std::iter::from_fn(|| batches.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()).any(|batch| batch.contains(&added));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(reported);
    }

    /// Two workspace folders, one with a `files.watcherInclude` link to the other. The first of the link and its target
    /// to be watched covers the other.
    #[cfg(unix)]
    #[test]
    fn a_removed_link_leaves_its_target_watched() {
        for link_first in [true, false] {
            let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("files-link-removed-{link_first}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let (folder, target) = (dir.join("a"), dir.join("b"));
            let link = folder.join("link");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::create_dir_all(target.join("sub")).unwrap();
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let (sender, batches) = channel();
            let mut watcher = Watcher::new(move |batch| drop(sender.send(batch))).unwrap();
            let roots = if link_first { [&folder, &link, &target] } else { [&folder, &target, &link] };
            for (id, root) in (0..).zip(roots) {
                watcher.watch(id, root, true, &["never".to_owned()]).unwrap();
            }
            forget_until_now(&batches, &folder);
            std::fs::remove_file(&link).unwrap();
            let removed = changes_until(&batches, &link, || {});
            let written = target.join("sub/a.txt");
            // Again until it is seen: the watch of the target starts on another thread.
            let after = changes_until(&batches, &written, || std::fs::write(&written, "").unwrap());
            std::fs::remove_dir_all(&dir).unwrap();
            assert!(removed.contains(&Change { path: link.clone(), kind: ChangeType::Deleted }), "{removed:?}");
            assert!(!removed.iter().any(|change| change.path == target), "the target is still there: {removed:?}");
            assert!(after.iter().any(|change| change.path == written), "the target has no watch: {after:?}");
            assert!(!after.iter().any(|change| change.path != link && change.path.starts_with(&link)), "the link is gone: {after:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_link_is_no_change_of_its_target() {
        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("files-link-replaced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (folder, target, other) = (dir.join("a"), dir.join("b"), dir.join("c"));
        let link = folder.join("link");
        for folder in [&folder, &target, &other] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::os::unix::fs::symlink(&target, &link).unwrap();
        std::os::unix::fs::symlink(&other, folder.join("new")).unwrap();
        let (sender, batches) = channel();
        let mut watcher = Watcher::new(move |batch| drop(sender.send(batch))).unwrap();
        for (id, root) in [(0, &folder), (1, &link), (2, &target)] {
            watcher.watch(id, root, true, &["never".to_owned()]).unwrap();
        }
        forget_until_now(&batches, &folder);
        std::fs::rename(folder.join("new"), &link).unwrap();
        let replaced = changes_until(&batches, &link, || {});
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(replaced.contains(&Change { path: link, kind: ChangeType::Added }), "{replaced:?}");
        assert!(!replaced.iter().any(|change| change.path == target), "{replaced:?}");
    }

    /// The include `lib` of a workspace that excludes `node_modules`, where it points.
    #[cfg(unix)]
    #[test]
    fn a_link_into_an_excluded_folder_reports_only_its_own_path() {
        for (n, exclude) in ["node_modules", "node_modules/", "**/node_modules"].into_iter().enumerate() {
            let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("files-link-excluded-{n}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let (target, link) = (dir.join("node_modules/dep"), dir.join("lib"));
            std::fs::create_dir_all(&target).unwrap();
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let (sender, batches) = channel();
            let mut watcher = Watcher::new(move |batch| drop(sender.send(batch))).unwrap();
            for (id, root) in [(0, &dir), (1, &link)] {
                watcher.watch(id, root, true, &[exclude.to_owned()]).unwrap();
            }
            std::fs::write(target.join("a.txt"), "").unwrap();
            let written = changes_until(&batches, &link.join("a.txt"), || {});
            std::fs::remove_dir_all(&dir).unwrap();
            assert!(written.iter().any(|change| change.path == link.join("a.txt")), "{exclude}: {written:?}");
            assert!(!written.iter().any(|change| change.path.starts_with(&target)), "{exclude}: {written:?}");
        }
    }

    /// Every change up to the batch with `wanted`, for 5 s at most; `act` runs before each wait.
    #[cfg(unix)]
    fn changes_until(batches: &Receiver<Vec<Change>>, wanted: &Path, act: impl Fn()) -> Vec<Change> {
        let mut seen: Vec<Change> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !seen.iter().any(|change| change.path == wanted) {
            act();
            seen.extend(batches.recv_timeout(Duration::from_millis(200)).into_iter().flatten());
        }
        seen
    }

    /// FSEvents still reports what was made before the watch, on a busy machine after a long silence. It keeps the order, so all of
    /// it is there once a new file in the watched `folder` is reported.
    #[cfg(unix)]
    fn forget_until_now(batches: &Receiver<Vec<Change>>, folder: &Path) {
        let marker = folder.join("marker");
        std::fs::write(&marker, "").unwrap();
        let seen = changes_until(batches, &marker, || {});
        assert!(seen.iter().any(|change| change.path == marker), "{seen:?}");
        while batches.recv_timeout(Duration::from_millis(300)).is_ok() {}
    }

    /// parcelWatcher.ts `startWatching`: a covered recursive watch that cannot be watched once the one covering it
    /// ends is `onUnexpectedError`, as at its first subscription.
    #[cfg(unix)]
    #[test]
    fn a_covered_recursive_watch_that_fails_after_unwatch_reaches_on_error_as_unexpected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("files-unwatch-denied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let (errors, seen) = channel();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.on_error(Arc::new(move |error: &notify::Error| errors.send(is_unexpected(error)).unwrap()));
        watcher.watch(1, &dir, true, &[]).unwrap();
        watcher.watch(2, &dir.join("sub"), true, &[]).unwrap();
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o000)).unwrap();
        watcher.unwatch(1);
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let unexpected: Vec<bool> = seen.try_iter().collect();
        if unexpected.is_empty() && watcher.watches.lock().unwrap()[&2].registered {
            return eprintln!("skipped: a folder without read permission can be watched (root, or FSEvents on macOS)");
        }
        assert_eq!(unexpected, [true]);
        assert!(watcher.watches.lock().unwrap()[&2].suspended);
    }

    /// notify hands the event handler the watch limit only from a recursive watch's walk, also with no recursive root
    /// left (a failed recursive watch's walk keeps its folders); a failing read without a path is reported once.
    #[test]
    fn an_error_after_the_watch_reaches_on_error() {
        let (sender, _receiver) = channel();
        let (errors, seen) = channel();
        let slot = reporting_to(Arc::new(move |error: &notify::Error| errors.send(is_recursive_watch_limit(error)).unwrap()));
        forward(Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch).add_path(PathBuf::from("/a/new"))), &sender, &slot, &Mutex::default());
        assert_eq!(seen.try_recv(), Ok(true));
        forward(Err(notify::Error::io(std::io::Error::other("read failed"))), &sender, &slot, &Mutex::default());
        forward(Err(notify::Error::io(std::io::Error::other("read failed"))), &sender, &slot, &Mutex::default());
        assert_eq!(seen.try_iter().count(), 1);
    }

    /// parcelWatcher.ts `onUnexpectedError`: another error of the backend below a recursive watch, or of the whole
    /// backend, reaches `on_error` as EUNKNOWN; nodejsWatcherLib.ts only logs a flat watch's.
    #[test]
    fn another_error_after_a_recursive_watch_reaches_on_error_as_unexpected() {
        let (sender, _receiver) = channel();
        let (errors, seen) = channel();
        let slot = reporting_to(Arc::new(move |error: &notify::Error| errors.send((is_unexpected(error), error.to_string())).unwrap()));
        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("files-watch-unexpected-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &dir, true, &[]).unwrap();
        let roots = watcher.recursive_roots.clone();
        let failed = |path: &Path| notify::Error::io(std::io::Error::other("read failed")).add_path(path.into());
        forward(Err(failed(&dir.join("b"))), &sender, &slot, &roots);
        let (unexpected, message) = seen.try_recv().unwrap();
        assert!(unexpected, "{message}");
        assert_eq!(message, format!("Unexpected error: read failed (EUNKNOWN) about {:?}", [dir.join("b")]));
        forward(Err(notify::Error::io(std::io::Error::other("read failed"))), &sender, &slot, &roots);
        assert!(seen.try_recv().unwrap().0, "the backend's error");
        forward(Err(notify::Error::io(std::io::Error::other("read failed"))), &sender, &slot, &roots);
        assert!(seen.try_recv().is_err(), "the backend's error is reported once");
        forward(Err(failed(Path::new("/c"))), &sender, &slot, &roots);
        assert!(!seen.try_recv().unwrap().0, "a flat watch's error");
        forward(Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch).add_path(dir.join("b"))), &sender, &slot, &roots);
        let (unexpected, message) = seen.try_recv().unwrap();
        assert!(!unexpected && message.contains(RECURSIVE_WATCH_LIMIT), "the limit: {message}");
        forward(Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch).add_path(dir.join("c"))), &sender, &slot, &roots);
        assert!(seen.try_recv().is_err(), "the limit is reported once (parcelWatcher.ts `enospcErrorLogged`)");
        watcher.unwatch(1);
        forward(Err(failed(&dir.join("b"))), &sender, &slot, &roots);
        assert!(!seen.try_recv().unwrap().0, "no recursive watch");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!is_unexpected(&notify::Error::new(notify::ErrorKind::MaxFilesWatch)));
    }

    /// A recursive watch the unwatched one covered is still a recursive watch for the errors below it.
    #[test]
    fn an_error_below_a_covered_recursive_watch_is_unexpected_after_unwatch() {
        let (sender, _receiver) = channel();
        let (errors, seen) = channel();
        let slot = reporting_to(Arc::new(move |error: &notify::Error| errors.send(is_unexpected(error)).unwrap()));
        let dir = std::env::temp_dir().join(format!("files-watch-covered-error-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &dir, true, &[]).unwrap();
        watcher.watch(2, &dir.join("sub"), true, &[]).unwrap();
        watcher.unwatch(1);
        forward(Err(notify::Error::io(std::io::Error::other("read failed")).add_path(dir.join("sub/b"))), &sender, &slot, &watcher.recursive_roots);
        drop(watcher);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(seen.try_recv(), Ok(true));
    }

    /// An error below a recursive watch asked for through a symlink is EUNKNOWN under either root: notify names the
    /// paths below the one it was given, `canonicalize` the realpath.
    #[cfg(unix)]
    #[test]
    fn an_error_below_a_symlinked_recursive_root_reaches_on_error_as_unexpected() {
        let (sender, _receiver) = channel();
        let (errors, seen) = channel();
        let slot = reporting_to(Arc::new(move |error: &notify::Error| errors.send(is_unexpected(error)).unwrap()));
        let dir = std::env::temp_dir().join(format!("files-watch-symlinked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &dir.join("link"), true, &[]).unwrap();
        let failed = |path: PathBuf| Err(notify::Error::io(std::io::Error::other("read failed")).add_path(path));
        forward(failed(dir.join("link/b")), &sender, &slot, &watcher.recursive_roots);
        forward(failed(std::fs::canonicalize(dir.join("real")).unwrap().join("b")), &sender, &slot, &watcher.recursive_roots);
        drop(watcher);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(seen.try_iter().collect::<Vec<_>>(), [true, true]);
    }

    /// Parcel's inotify backend does not descend into symbolic links (`InotifyBackend.cc`). A link to another
    /// directory, and a link back to the watched directory, stay unfollowed: no events from the target, no
    /// "symbolic link loop".
    #[cfg(target_os = "linux")]
    #[test]
    fn a_recursive_watch_does_not_follow_a_symbolic_link() {
        let root = std::env::temp_dir().join(format!("files-watch-nofollow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("project");
        let outside = root.join("outside");
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();
        let (errors, seen_errors) = channel();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| drop(sender.send(changes))).unwrap();
        watcher.on_error(Arc::new(move |error: &notify::Error| drop(errors.send(error.to_string()))));
        watcher.watch(1, &dir, true, &[]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(outside.join("secret.txt"), "").unwrap();
        std::fs::write(dir.join("real/seen.txt"), "").unwrap();
        let mut seen = Vec::new();
        while let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3)) {
            seen.extend(changes);
            if seen.iter().any(|change| change.path == dir.join("real/seen.txt")) {
                break;
            }
        }
        let errors: Vec<String> = seen_errors.try_iter().collect();
        drop(watcher);
        let _ = std::fs::remove_file(dir.join("loop"));
        let _ = std::fs::remove_dir_all(&root);
        assert!(seen.iter().any(|change| change.path == dir.join("real/seen.txt")), "{seen:?}");
        assert!(!seen.iter().any(|change| change.path.ends_with("secret.txt")), "{seen:?}");
        assert!(!errors.iter().any(|error| error.contains("symbolic link loop")), "{errors:?}");
    }

    /// parcelWatcher.ts `startWatching`: a recursive subscription that fails is `onUnexpectedError`, a flat one is
    /// only logged (nodejsWatcherLib.ts); a path `isPathValid` cannot stat (below a file, ENOTDIR, or below a folder
    /// without access, EACCES) or that is missing is only traced. Each is suspended (baseWatcher.ts `onDidWatchFail`).
    #[cfg(unix)]
    #[test]
    fn a_recursive_watch_that_fails_reaches_on_error_as_unexpected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("files-watch-denied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let denied = dir.join("denied");
        std::fs::create_dir_all(denied.join("inner")).unwrap();
        std::fs::write(dir.join("file"), "").unwrap();
        std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
        let (errors, seen) = channel();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.on_error(Arc::new(move |error: &notify::Error| errors.send(is_unexpected(error)).unwrap()));
        let recursive = watcher.watch(1, &denied, true, &[]);
        let flat = watcher.watch(2, &denied, false, &[]);
        let missing = watcher.watch(3, Path::new("/nonexistent/folder"), true, &[]);
        let below_a_file = watcher.watch(4, &dir.join("file/sub"), true, &[]);
        let below_denied = watcher.watch(5, &denied.join("inner"), true, &[]);
        std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        if watcher.watches.lock().unwrap()[&1].registered {
            return eprintln!("skipped: a folder without read permission can be watched (root, or FSEvents on macOS)");
        }
        assert!(recursive.is_ok() && flat.is_ok() && missing.is_ok() && below_a_file.is_ok() && below_denied.is_ok());
        assert_eq!(seen.try_iter().collect::<Vec<_>>(), [true, false]);
        assert!(watcher.watches.lock().unwrap().values().all(|watch| watch.suspended));
    }

    /// baseWatcher.ts `resumeWatchRequest`: a suspended recursive watch whose folder appears and cannot be watched
    /// is `onUnexpectedError`, as at its first subscription.
    #[cfg(unix)]
    #[test]
    fn a_suspended_watch_that_fails_once_its_folder_appears_reaches_on_error_as_unexpected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("files-watch-resume-denied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (errors, seen) = channel();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.on_error(Arc::new(move |error: &notify::Error| errors.send(is_unexpected(error)).unwrap()));
        watcher.watch(1, &dir, true, &[]).unwrap();
        // The folder appears without read permission at once, before the poller can see it readable. It keeps write
        // permission: macOS renames a folder only with write permission on the folder itself.
        let staged = dir.with_extension("staged");
        let _ = std::fs::remove_dir(&staged);
        std::fs::create_dir(&staged).unwrap();
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o300)).unwrap();
        std::fs::rename(&staged, &dir).unwrap();
        let unexpected = seen.recv_timeout(Duration::from_secs(3));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        if unexpected.is_err() && watcher.watches.lock().unwrap()[&1].registered {
            return eprintln!("skipped: a folder without read permission can be watched (root, or FSEvents on macOS)");
        }
        assert_eq!(unexpected, Ok(true));
        assert!(watcher.watches.lock().unwrap()[&1].suspended, "suspended again");
    }

    /// baseWatcher.ts `onDidWatchFail`: a watch that fails on a folder that exists is suspended and watched again only
    /// once the folder is created again (`doMonitorWithNodeJS`: from not found to found), not while it stays.
    #[cfg(unix)]
    #[test]
    fn a_watch_that_fails_on_an_existing_folder_resumes_once_the_folder_is_created_again() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("files-watch-fail-existing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| drop(sender.send(changes))).unwrap();
        let watched = watcher.watch(1, &dir, true, &[]);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        if watcher.watches.lock().unwrap()[&1].registered {
            std::fs::remove_dir_all(&dir).unwrap();
            return eprintln!("skipped: a folder without read permission can be watched (root)");
        }
        assert!(watched.is_ok() && watcher.watches.lock().unwrap()[&1].suspended);
        // Readable now, but it was not created again: several polls later the watch is still suspended.
        std::thread::sleep(SUSPENDED_POLL * 6);
        assert!(watcher.watches.lock().unwrap()[&1].suspended);
        std::fs::remove_dir(&dir).unwrap();
        std::thread::sleep(SUSPENDED_POLL * 3);
        std::fs::create_dir(&dir).unwrap();
        let wanted = change(dir.to_str().unwrap(), Added);
        let mut changes = Vec::new();
        while !changes.contains(&wanted)
            && let Ok(batch) = receiver.recv_timeout(Duration::from_secs(3))
        {
            changes.extend(batch);
        }
        assert!(changes.contains(&wanted), "{changes:?}");
        assert!(watcher.watches.lock().unwrap()[&1].registered);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// watcher.ts `canRestart`: only an error that names no request, and not the watch limit (ENOSPC) or the handle
    /// limit (EMFILE).
    #[test]
    fn only_an_error_of_the_whole_backend_can_restart() {
        let failed = || notify::Error::io(std::io::Error::other("read failed"));
        assert!(can_restart(&failed()));
        assert!(!can_restart(&failed().add_path(PathBuf::from("/a"))));
        assert!(!can_restart(&notify::Error::new(notify::ErrorKind::MaxFilesWatch)));
        #[cfg(unix)]
        assert!(!can_restart(&notify::Error::io(std::io::Error::from_raw_os_error(libc::EMFILE))));
    }

    /// watcher.ts `AbstractWatcherClient.onError`: an unexpected error of the recursive watcher that names no request
    /// restarts it, a new backend with every watch again, up to `MAX_RESTARTS` times; not a flat watcher's
    /// (nodejsWatcher.ts has no `onDidError`). notify's inotify loop repeats a failing read every turn, so the repeats
    /// of one backend restart it once, and the error is reported once.
    #[test]
    fn an_unexpected_error_of_the_backend_restarts_the_watcher() {
        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("files-watch-restart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let failed = || Err(notify::Error::io(std::io::Error::other("read failed")));
        let mut flat = Watcher::new(|_| {}).unwrap();
        flat.watch(1, &dir.join("flat.txt"), false, &[]).unwrap();
        let mut handler = handler_of(&flat, channel().0);
        handler.handle_event(failed());
        assert_eq!(handler.restarts.load(Ordering::SeqCst), 0, "a flat watcher's");
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let (errors, seen) = channel();
        watcher.on_error(Arc::new(move |error: &notify::Error| drop(errors.send(error.to_string()))));
        watcher.watch(2, &dir, true, &[]).unwrap();
        let (sender, receiver) = channel();
        let mut handler = handler_of(&watcher, sender);
        for _ in 0..3 {
            handler.handle_event(failed());
        }
        assert_eq!(handler.restarts.load(Ordering::SeqCst), 1);
        for backend in 1..=MAX_RESTARTS {
            Handler { backend, ..handler.clone() }.handle_event(failed());
        }
        assert_eq!(handler.restarts.load(Ordering::SeqCst), MAX_RESTARTS + 1, "gave up");
        // workspaceWatcher.ts offers a reload for the EUNKNOWN.
        assert_eq!(seen.try_iter().collect::<Vec<_>>(), ["Unexpected error: read failed (EUNKNOWN)"]);
        // The backend is the restarted one: its events come through this handler.
        let file = dir.join("after.txt");
        let mut restarted = false;
        for _ in 0..60 {
            std::fs::write(&file, "x").unwrap();
            if let Ok(change) = receiver.recv_timeout(Duration::from_millis(50)) {
                restarted = change.path.starts_with(&dir);
                break;
            }
        }
        drop(watcher);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(restarted);
    }

    /// watcher.ts `init` disposes the failed watcher before it creates the next (`MutableDisposable.value`), so a
    /// restart works with room for one inotify instance. Run again inside a user namespace, where
    /// `/proc/sys/user/max_inotify_instances` may be lowered.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_restart_releases_the_failed_backend_first() {
        in_a_user_namespace("a_restart_releases_the_failed_backend_first_in_a_user_namespace");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run by a_restart_releases_the_failed_backend_first inside a user namespace"]
    fn a_restart_releases_the_failed_backend_first_in_a_user_namespace() {
        assert!(std::env::var_os(UNSHARED).is_some(), "run only by the test above: it would lower the limit of this user namespace");
        let dir = std::env::temp_dir().join(format!("files-watch-restart-one-instance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &dir, true, &[]).unwrap();
        std::fs::write("/proc/sys/user/max_inotify_instances", "1").unwrap();
        let (sender, receiver) = channel();
        let mut handler = handler_of(&watcher, sender);
        handler.handle_event(Err(notify::Error::io(std::io::Error::other("read failed"))));
        let mut restarted = false;
        for _ in 0..60 {
            std::fs::write(dir.join("after.txt"), "x").unwrap();
            if receiver.recv_timeout(Duration::from_millis(50)).is_ok() {
                restarted = true;
                break;
            }
        }
        drop(watcher);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(restarted);
    }

    /// watcher.ts `restart` watches every request again on a new backend, so a watch that failed on a folder that has
    /// become readable is watched again.
    #[cfg(unix)]
    #[test]
    fn a_restart_watches_a_suspended_watch_again() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("files-watch-restart-suspended-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("denied")).unwrap();
        std::fs::set_permissions(dir.join("denied"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &dir.join("denied"), true, &[]).unwrap();
        std::fs::set_permissions(dir.join("denied"), std::fs::Permissions::from_mode(0o755)).unwrap();
        if watcher.watches.lock().unwrap()[&1].registered {
            std::fs::remove_dir_all(&dir).unwrap();
            return eprintln!("skipped: a folder without read permission can be watched (root)");
        }
        let mut handler = handler_of(&watcher, channel().0);
        handler.handle_event(Err(notify::Error::io(std::io::Error::other("read failed"))));
        let deadline = Instant::now() + Duration::from_secs(3);
        while !watcher.watches.lock().unwrap()[&1].registered && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let registered = watcher.watches.lock().unwrap()[&1].registered;
        drop(watcher);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(registered);
    }

    /// watcher.ts `onError`: once `MAX_RESTARTS` are used up, an error no longer restarts the watcher, so a watch that
    /// failed on a folder that has become readable stays suspended.
    #[cfg(unix)]
    #[test]
    fn a_watcher_that_gave_up_does_not_restart() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("files-watch-gave-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("denied")).unwrap();
        std::fs::set_permissions(dir.join("denied"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &dir.join("denied"), true, &[]).unwrap();
        std::fs::set_permissions(dir.join("denied"), std::fs::Permissions::from_mode(0o755)).unwrap();
        if watcher.watches.lock().unwrap()[&1].registered {
            std::fs::remove_dir_all(&dir).unwrap();
            return eprintln!("skipped: a folder without read permission can be watched (root)");
        }
        let handler = handler_of(&watcher, channel().0);
        handler.restarts.store(MAX_RESTARTS, Ordering::SeqCst);
        Handler { backend: MAX_RESTARTS, ..handler }.handle_event(Err(notify::Error::io(std::io::Error::other("read failed"))));
        std::thread::sleep(Duration::from_millis(300));
        let suspended = watcher.watches.lock().unwrap()[&1].suspended;
        drop(watcher);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(suspended);
    }

    fn reporting_to(on_error: OnError) -> Errors {
        Mutex::new(ErrorReport { on_error: Some(on_error), ..Default::default() })
    }

    /// Set by the test that runs the ignored one in a user namespace it made: run directly, also in a rootless
    /// container, it would lower that namespace's `/proc/sys/user/max_inotify_watches`.
    #[cfg(target_os = "linux")]
    const UNSHARED: &str = "RSCODE_TEST_IN_NEW_USER_NAMESPACE";

    /// Cases from src/vs/platform/files/test/common/watcher.test.ts `EventCoalescer`.
    #[test]
    fn coalesces_like_the_event_coalescer() {
        assert_eq!(
            coalesce([change("/a/b.txt", Added), change("/a/b.txt", Deleted), change("/a/c.txt", Deleted), change("/a/c.txt", Added)]),
            [change("/a/c.txt", Updated)]
        );
        assert_eq!(coalesce([change("/a/d.txt", Added), change("/a/d.txt", Updated)]), [change("/a/d.txt", Added)]);
        assert_eq!(
            coalesce([change("/a/f/g.txt", Deleted), change("/a/f", Deleted), change("/a/x.txt", Updated)]),
            [change("/a/f", Deleted), change("/a/x.txt", Updated)]
        );
        assert_eq!(coalesce([change("/a/B.txt", Deleted), change("/a/b.txt", Added)]), [change("/a/B.txt", Deleted), change("/a/b.txt", Added)]);
        let two_files_on_linux = coalesce([change("/a/B.txt", Updated), change("/a/b.txt", Updated)]);
        assert_eq!(two_files_on_linux.len(), if cfg!(target_os = "linux") { 2 } else { 1 });
    }

    #[test]
    fn reports_changes_below_the_requested_path_minus_excludes() {
        let dir = std::env::temp_dir().join(format!("files-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git/objects")).unwrap();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| sender.send(changes).unwrap()).unwrap();
        watcher.watch(1, &dir, true, &[".git/objects/**".to_string()]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(dir.join(".git/objects/ignored"), "").unwrap();
        std::fs::write(dir.join("seen.txt"), "").unwrap();
        let mut seen = Vec::new();
        while let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3)) {
            seen.extend(changes);
            if seen.iter().any(|change| change.path == dir.join("seen.txt")) {
                break;
            }
        }
        // /var/folders is a link to /private/var/folders; the path comes back as requested.
        assert!(seen.contains(&change(dir.join("seen.txt").to_str().unwrap(), Added)), "{seen:?}");
        // FSEvents may still report the folders made just before the watch; only `.git/objects/**` is excluded.
        assert!(!seen.iter().any(|change| change.path.starts_with(dir.join(".git/objects"))), "{seen:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// parcelWatcher.ts's inotify backend takes no watch of a folder its ignore option excludes (issue 301): with the
    /// user's watch limit nearly spent, the excluded folders do not reach it.
    #[cfg(target_os = "linux")]
    #[test]
    fn excluded_folders_take_no_watch() {
        in_a_user_namespace("excluded_folders_take_no_watch_in_a_user_namespace");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run by excluded_folders_take_no_watch inside a user namespace"]
    fn excluded_folders_take_no_watch_in_a_user_namespace() {
        assert!(std::env::var_os(UNSHARED).is_some(), "run only by the test above: it would lower the limit of this user namespace");
        let dir = std::env::temp_dir().join(format!("files-watch-excluded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for id in 0..20 {
            std::fs::create_dir_all(dir.join(format!("build/{id}/deep"))).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        std::fs::write("/proc/sys/user/max_inotify_watches", "10").unwrap();
        watcher.watch(1, &dir, true, &["**/build/**".to_string()]).unwrap();
        let registered = watcher.watches.lock().unwrap()[&1].registered;
        drop(watcher);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(registered, "the root and src fit in the limit; the excluded build folders took no watch");
    }

    // tsserver watches each file it reads: 2000 watches below a workspace folder took seconds of a core.
    #[test]
    fn files_below_a_recursive_watch_do_not_restart_the_stream() {
        let dir = std::env::temp_dir().join(format!("files-watch-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for id in 1..=2000 {
            std::fs::write(dir.join(format!("{id}.ts")), "").unwrap();
        }
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(0, &dir, true, &[]).unwrap();
        let start = Instant::now();
        for id in 1..=2000 {
            watcher.watch(id, &dir.join(format!("{id}.ts")), false, &[]).unwrap();
        }
        assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_below_a_recursive_watch_keeps_its_events_when_that_watch_goes() {
        let dir = std::env::temp_dir().join(format!("files-watch-covered-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("watched.txt");
        std::fs::write(&file, "").unwrap();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| sender.send(changes).unwrap()).unwrap();
        watcher.watch(1, &dir, true, &[]).unwrap();
        watcher.watch(2, &file, false, &[]).unwrap();
        assert!(!watcher.watches.lock().unwrap()[&2].registered, "the folder's stream covers the file");
        watcher.unwatch(1);
        assert!(watcher.watches.lock().unwrap()[&2].registered);
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(&file, "changed").unwrap();
        let mut seen = Vec::new();
        while let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3)) {
            seen.extend(changes);
            if seen.iter().any(|change| change.path == file) {
                break;
            }
        }
        assert!(seen.iter().any(|change| change.path == file), "{seen:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// nodejsWatcherLib.ts `doWatchWithNodeJS`: a watched file's change names the requested path, which a reload reads.
    #[test]
    fn a_watched_file_reports_its_own_path() {
        let dir = std::env::temp_dir().join(format!("files-watch-single-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("alone.txt");
        std::fs::write(&file, "").unwrap();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| sender.send(changes).unwrap()).unwrap();
        watcher.watch(1, &file, false, &[]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(&file, "changed").unwrap();
        let mut seen: Vec<Change> = Vec::new();
        while let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3)) {
            seen.extend(changes);
            if seen.iter().any(|change| change.path == file) {
                break;
            }
        }
        // `Path` equality ignores a trailing separator; its file Uri does not. FSEvents may also
        // report the file's creation just before the watch, as the same path.
        std::fs::remove_dir_all(&dir).unwrap();
        let mut delivered: Vec<&OsStr> = seen.iter().map(|change| change.path.as_os_str()).collect();
        delivered.dedup();
        assert_eq!(delivered, [file.as_os_str()]);
    }

    #[test]
    fn only_live_included_workspace_files_can_reuse_the_stream() {
        let dir = std::env::temp_dir().join(format!("files-watch-reuse-{}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let file = src.join("file.ts");
        let excluded = src.join("excluded.ts");
        let other_case = src.join("case.ts");
        let outside = dir.join("outside.ts");
        for path in [&file, &excluded, &other_case, &outside] {
            std::fs::write(path, "").unwrap();
        }
        let changes = FileChanges::default();
        let subscription = changes.subscribe(|_| {});
        let mut window = Watcher::new(|_| {}).unwrap();
        window.watch(1, &src, true, &["**/excluded.ts".into(), "**/CASE.ts".into()]).unwrap();
        changes.set_workspace_watcher(&window);
        assert!(subscription.covers_file(&file));
        assert!(!subscription.covers_file(&src));
        assert!(!subscription.covers_file(&excluded));
        assert_eq!(subscription.covers_file(&other_case), cfg!(target_os = "linux"));
        assert!(!subscription.covers_file(&outside));
        assert!(!subscription.covers_file(&src.join("missing.ts")));
        let mut replacement = Watcher::new(|_| {}).unwrap();
        replacement.watch(2, &dir, true, &[]).unwrap();
        changes.set_workspace_watcher(&replacement);
        drop(window);
        assert!(subscription.covers_file(&outside));
        replacement.unwatch(2);
        assert!(!subscription.covers_file(&file));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn covers_flat_reuses_workspace_watch_for_git_dirs_and_missing_worktrees() {
        let dir = std::env::temp_dir().join(format!("files-watch-covers-flat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let workspace = dir.join("workspace");
        let dot_git = workspace.join("repo/.git");
        let worktrees = dot_git.join("worktrees");
        let head = dot_git.join("HEAD");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&dot_git).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(&head, "ref: refs/heads/main\n").unwrap();

        let changes = FileChanges::default();
        let subscription = changes.subscribe(|_| {});

        // Default VS Code excludes only exclude `.git/objects/**` and `.git/subtree-cache/**`, not `.git` itself.
        let mut window = Watcher::new(|_| {}).unwrap();
        window.watch(1, &workspace, true, &["**/.git/objects/**".into(), "**/.git/subtree-cache/**".into()]).unwrap();
        changes.set_workspace_watcher(&window);
        assert!(subscription.covers_flat(&dot_git));
        assert!(subscription.covers_flat(&worktrees));
        assert!(subscription.covers_flat(&head));
        assert!(!subscription.covers_flat(&outside));
        assert!(!subscription.covers_flat(&outside.join("missing")));
        assert!(!subscription.covers_flat(&head.join("child")));
        #[cfg(unix)]
        {
            let link_outside = workspace.join("link-outside");
            let broken_link = workspace.join("broken-link");
            std::os::unix::fs::symlink(&outside, &link_outside).unwrap();
            std::os::unix::fs::symlink(dir.join("nowhere"), &broken_link).unwrap();
            assert!(!subscription.covers_flat(&link_outside));
            assert!(!subscription.covers_flat(&link_outside.join("missing")));
            assert!(!subscription.covers_flat(&broken_link));
            assert!(!subscription.covers_flat(&broken_link.join("missing")));
        }

        // Excluding `**/.git/**` excludes both `.git` direct children and `.git/worktrees`.
        let mut exclude_git = Watcher::new(|_| {}).unwrap();
        exclude_git.watch(2, &workspace, true, &["**/.git/**".into()]).unwrap();
        changes.set_workspace_watcher(&exclude_git);
        assert!(!subscription.covers_flat(&dot_git));
        assert!(!subscription.covers_flat(&worktrees));
        assert!(!subscription.covers_flat(&head));

        // Excluding `**/.git/*` excludes direct children of `.git` even though `.git` itself does not match.
        let mut exclude_git_children = Watcher::new(|_| {}).unwrap();
        exclude_git_children.watch(3, &workspace, true, &["**/.git/*".into()]).unwrap();
        changes.set_workspace_watcher(&exclude_git_children);
        assert!(!subscription.covers_flat(&dot_git));
        assert!(!subscription.covers_flat(&worktrees));

        // Excluding only `**/.git/worktrees/**` leaves `.git` covered but not `.git/worktrees`.
        let mut exclude_worktrees = Watcher::new(|_| {}).unwrap();
        exclude_worktrees.watch(4, &workspace, true, &["**/.git/worktrees/**".into()]).unwrap();
        changes.set_workspace_watcher(&exclude_worktrees);
        assert!(subscription.covers_flat(&dot_git));
        assert!(!subscription.covers_flat(&worktrees));

        exclude_worktrees.unwatch(4);
        assert!(!subscription.covers_flat(&dot_git));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_changes_reach_every_subscriber_until_it_drops() {
        let changes = FileChanges::default();
        let (first, heard_first) = channel::<Vec<Change>>();
        let (second, heard_second) = channel::<Vec<Change>>();
        let first = Mutex::new(first);
        let second = Mutex::new(second);
        let subscription = changes.subscribe(move |batch| first.lock().unwrap().send(batch.to_vec()).unwrap());
        let _kept = changes.subscribe(move |batch| second.lock().unwrap().send(batch.to_vec()).unwrap());
        changes.publish(&[change("/w/a.txt", Updated)]);
        drop(subscription);
        changes.publish(&[change("/w/b.txt", Added)]);
        assert_eq!(heard_first.try_iter().collect::<Vec<_>>(), [vec![change("/w/a.txt", Updated)]]);
        assert_eq!(heard_second.try_iter().collect::<Vec<_>>(), [vec![change("/w/a.txt", Updated)], vec![change("/w/b.txt", Added)]]);
    }

    /// nodejsWatcherLib.ts `onWatchedPathDeleted(requestResource)`: a watched folder's own deletion names the folder.
    #[test]
    fn a_deleted_watched_folder_reports_its_own_path() {
        let dir = std::env::temp_dir().join(format!("files-watch-own-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| sender.send(changes).unwrap()).unwrap();
        watcher.watch(1, &dir, true, &[]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::remove_dir(&dir).unwrap();
        let mut seen: Vec<Change> = Vec::new();
        while let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3)) {
            seen.extend(changes);
            if seen.iter().any(|change| change.path == dir && change.kind == Deleted) {
                break;
            }
        }
        // FSEvents may also report the folder's creation just before the watch.
        let mut deleted: Vec<&OsStr> = seen.iter().filter(|change| change.kind == Deleted).map(|change| change.path.as_os_str()).collect();
        deleted.dedup();
        assert_eq!(deleted, [dir.as_os_str()]);
    }

    /// A registered watch below a recursive watch that fails partway through notify's inotify walk keeps its events.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_watch_below_a_failed_recursive_watch_keeps_its_events() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("files-watch-failed-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("denied")).unwrap();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| sender.send(changes).unwrap()).unwrap();
        watcher.watch(1, &dir.join("a"), false, &[]).unwrap();
        std::fs::set_permissions(dir.join("denied"), std::fs::Permissions::from_mode(0o000)).unwrap();
        watcher.watch(2, &dir, true, &[]).unwrap();
        std::fs::set_permissions(dir.join("denied"), std::fs::Permissions::from_mode(0o755)).unwrap();
        if watcher.watches.lock().unwrap()[&2].registered {
            std::fs::remove_dir_all(&dir).unwrap();
            return eprintln!("skipped: a folder without read permission can be watched (root)");
        }
        std::thread::sleep(Duration::from_millis(200));
        let file = dir.join("a/file.txt");
        std::fs::write(&file, "").unwrap();
        let mut seen = Vec::new();
        while let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3)) {
            seen.extend(changes);
            if seen.iter().any(|change| change.path == file) {
                break;
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(seen.iter().any(|change| change.path == file), "{seen:?}");
    }

    /// baseWatcher.ts `onMonitoredPathAdded`: a folder missing when watched is reported added once it exists, then watched.
    #[test]
    fn a_missing_folder_is_watched_once_it_exists() {
        let dir = std::env::temp_dir().join(format!("files-watch-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| sender.send(changes).unwrap()).unwrap();
        watcher.watch(1, &dir, true, &[]).unwrap();
        let changes = FileChanges::default();
        changes.set_workspace_watcher(&watcher);
        let (restored, coverage) = channel();
        let _subscription = changes.subscribe(move |batch| {
            assert!(batch.is_empty());
            let _ = restored.send(());
        });
        std::fs::create_dir_all(&dir).unwrap();
        coverage.recv_timeout(Duration::from_secs(3)).expect("resuming the recursive watch publishes its coverage");
        let mut seen = Vec::new();
        while let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3)) {
            seen.extend(changes);
            if seen.contains(&change(dir.to_str().unwrap(), Added)) {
                break;
            }
        }
        assert!(seen.contains(&change(dir.to_str().unwrap(), Added)), "{seen:?}");
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(dir.join("later.txt"), "").unwrap();
        while let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3)) {
            seen.extend(changes);
            if seen.iter().any(|change| change.path == dir.join("later.txt")) {
                break;
            }
        }
        assert!(seen.iter().any(|change| change.path == dir.join("later.txt")), "{seen:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// parcelWatcher.test.ts 'deleting watched path without correlation restarts watching'.
    #[test]
    #[cfg_attr(windows, ignore = "skipped on Windows upstream too, flaky there (parcelWatcher.test.ts)")]
    fn a_deleted_folder_is_watched_again_once_it_is_back() {
        let dir = std::env::temp_dir().join(format!("files-watch-deleted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (sender, receiver) = channel();
        let mut watcher = Watcher::new(move |changes| sender.send(changes).unwrap()).unwrap();
        watcher.watch(1, &dir, true, &[]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let wait_for = |seen: &mut Vec<Change>, wanted: &Change| {
            while !seen.contains(wanted)
                && let Ok(changes) = receiver.recv_timeout(Duration::from_secs(3))
            {
                seen.extend(changes);
            }
            assert!(seen.contains(wanted), "{seen:?}");
        };
        let mut seen = Vec::new();
        std::fs::remove_dir(&dir).unwrap();
        wait_for(&mut seen, &change(dir.to_str().unwrap(), Deleted));
        std::fs::create_dir(&dir).unwrap();
        wait_for(&mut seen, &change(dir.to_str().unwrap(), Added));
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(dir.join("back.txt"), "").unwrap();
        wait_for(&mut seen, &change(dir.join("back.txt").to_str().unwrap(), Added));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_queue_start_retries_without_waiting_for_a_walk() {
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let path = std::env::current_dir().unwrap();
        let request = Queued::Watch { id: 1, path: path.clone(), recursive: false, excludes: Vec::new() };
        let watches = watcher.watches.clone();
        let walking = watches.lock().unwrap();
        let mut attempts = 0;
        watcher.send_with(request, |watcher| {
            attempts += 1;
            if attempts == 1 { Err(std::io::Error::other("cannot start worker")) } else { watcher.start_queue() }
        });
        drop(walking);
        assert_eq!(watcher.roots(), [path]);
    }

    #[test]
    fn failed_queue_starts_preserve_request_order_until_recovery() {
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let (errors, reported) = channel();
        watcher.on_error(Arc::new(move |_| errors.send(()).unwrap()));
        let path = std::env::current_dir().unwrap();
        let request = Queued::Watch { id: 1, path: path.clone(), recursive: false, excludes: Vec::new() };
        watcher.send_with(request, |_| Err(std::io::Error::other("cannot start worker")));
        assert!(watcher.queue.is_none());
        assert_eq!(reported.try_iter().count(), 2);
        watcher.queue_watch(2, path.join("later"), false, Vec::new());
        assert!(watcher.roots().contains(&path));
        watcher.queue_unwatch(1);
        assert_eq!(watcher.roots(), [path.join("later")]);
    }

    #[test]
    fn a_disconnected_queue_retries_the_current_request() {
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let (errors, reported) = channel();
        watcher.on_error(Arc::new(move |_| errors.send(()).unwrap()));
        watcher.queue = Some(channel().0);
        let path = std::env::current_dir().unwrap();
        watcher.queue_watch(1, path.clone(), false, Vec::new());
        assert_eq!(watcher.roots(), [path]);
        reported.try_recv().unwrap();
        watcher.queue_unwatch(1);
        assert!(watcher.roots().is_empty());
    }

    /// rscode#848, rscode#1079: `queue_watch` returns while another watch holds the watcher, as a recursive walk of a
    /// large tree or of a mount that does not answer holds it, and the watch is there once the walk ends.
    #[test]
    fn a_queued_watch_does_not_wait_for_the_watch_before_it() {
        let dir = std::env::temp_dir().join(format!("files-queue-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (sender, batches) = channel();
        let mut watcher = Watcher::new(move |batch| drop(sender.send(batch))).unwrap();
        let walking = watcher.watches.clone();
        let walk = walking.lock().unwrap();
        watcher.queue_watch(1, dir.clone(), true, Vec::new());
        watcher.queue_watch(2, dir.join("later.txt"), false, Vec::new());
        drop(walk);
        assert_eq!(watcher.roots().len(), 2);
        std::fs::write(dir.join("a.txt"), "").unwrap();
        let wanted = change(dir.join("a.txt").to_str().unwrap(), Added);
        let mut changes = Vec::new();
        while !changes.contains(&wanted)
            && let Ok(batch) = batches.recv_timeout(Duration::from_secs(3))
        {
            changes.extend(batch);
        }
        assert!(changes.contains(&wanted), "{changes:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two `folder_watch` are equal only when no change can have gone by between them.
    #[test]
    fn a_folder_watch_tells_whether_a_change_can_have_gone_by() {
        let dir = std::env::temp_dir().join(format!("files-folder-watch-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let excludes = vec![".git/objects/**".to_string()];
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(2, &dir.join("sub"), false, &[]).unwrap();
        watcher.watch(1, &dir, true, &excludes).unwrap();
        // The events of the test alone, not those of the folder made above.
        *watcher.fs_events.lock().unwrap() = Box::new(notify::NullWatcher);
        let first = watcher.folder_watch(&dir).unwrap();
        assert_eq!(first.excludes, excludes);
        assert_eq!(watcher.folder_watch(&dir), Some(first.clone()));
        assert_eq!(watcher.folder_watch(&dir.join("sub")), None, "watched flat");
        assert_eq!(watcher.folder_watch(dir.parent().unwrap()), None);

        let watches = watcher.watches.clone();
        let walk = watches.lock().unwrap();
        assert_eq!(watcher.folder_watch(&dir), None, "another thread holds the watches");
        drop(walk);

        let mut handler = handler_of(&watcher, channel().0);
        handler.handle_event(Ok(notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan)));
        let after_lost_events = watcher.folder_watch(&dir).unwrap();
        assert_ne!(after_lost_events, first);

        watcher.unwatch(1);
        assert_eq!(watcher.folder_watch(&dir), None);
        watcher.watch(3, &dir, true, &excludes).unwrap();
        assert_ne!(watcher.folder_watch(&dir).unwrap(), after_lost_events, "another watch");

        let before = watcher.folder_watch(&dir);
        report(&watcher.errors, &failed_watch(notify::Error::path_not_found(), &dir.join("deleted"), true));
        assert_eq!(watcher.folder_watch(&dir), before, "a folder that is gone needs no watch");
        handler.handle_event(Err(notify::Error::generic("cannot watch").add_path(dir.join("sub"))));
        assert_eq!(watcher.folder_watch(&dir), None, "a folder below is not watched");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// notify's side of a watcher, run by the test one path at a time.
    struct StubBackend<F>(F);

    impl<F: FnMut(&PathOp) -> notify::Result<()>> notify::Watcher for StubBackend<F> {
        fn new<H: notify::EventHandler>(_: H, _: notify::Config) -> notify::Result<Self> {
            Err(notify::Error::generic("made by the test"))
        }

        fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
            self.0(&PathOp::Watch(path.into(), notify::WatchPathConfig::new(mode)))
        }

        fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
            self.0(&PathOp::unwatch(path))
        }

        fn kind() -> notify::WatcherKind {
            notify::WatcherKind::NullWatcher
        }
    }

    /// A walk leaves folders without a watch until it ends, so until then nothing tells whether they changed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_watch_waits_for_the_walk_to_reach_every_folder() {
        let dir = std::env::temp_dir().join(format!("files-walk-folder-watch-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let ((reached, at_sub), (go_on, may_go_on)) = (channel(), channel::<()>());
        let sub = dir.join("sub");
        *watcher.fs_events.lock().unwrap() = Box::new(StubBackend(move |op: &PathOp| {
            if op.as_path() == sub {
                reached.send(()).unwrap();
                may_go_on.recv().unwrap();
            }
            Ok(())
        }));
        watcher.queue_watch(1, dir.clone(), true, vec![".git/objects/**".to_owned()]);
        at_sub.recv().unwrap();
        assert_eq!(watcher.folder_watch(&dir), None, "its walk goes on");
        go_on.send(()).unwrap();
        watcher.flush();
        let walked = watcher.folder_watch(&dir).unwrap();

        std::thread::scope(|scope| {
            scope.spawn(|| watch_folders(&watcher.watches, &watcher.fs_events, &watcher.errors, 1, None));
            at_sub.recv().unwrap();
            go_on.send(()).unwrap();
        });
        assert_ne!(watcher.folder_watch(&dir).unwrap(), walked, "a change can have gone by during the walk");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two filtered watches share the folders both keep: each one's walk adds its own, and its end removes only those.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_recursive_watch_enters_a_folder_another_one_walks() {
        let dir = std::env::temp_dir().join(format!("files-walk-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (above, below) = (dir.join("above"), dir.join("above/below"));
        let (only_below, only_above) = (below.join("other"), below.join("excluded"));
        for folder in [&only_below, &only_above] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let watched = |watcher: &Watcher| {
            let mut watched: Vec<PathBuf> = watcher.fs_events.lock().unwrap().watched_paths().unwrap().into_iter().map(|watched| watched.path).collect();
            watched.sort();
            watched
        };
        watcher.watch(1, &below, true, &["**/excluded/**".to_owned()]).unwrap();
        watcher.watch(2, &above, true, &["**/other/**".to_owned()]).unwrap();
        assert_eq!(watched(&watcher), [above.clone(), below.clone(), only_above.clone(), only_below.clone()]);
        std::fs::create_dir_all(dir.join("new/excluded")).unwrap();
        std::fs::create_dir_all(dir.join("new/other")).unwrap();
        std::fs::rename(dir.join("new"), below.join("new")).unwrap();
        let moved = [below.join("new"), below.join("new/excluded"), below.join("new/other")];
        let deadline = Instant::now() + Duration::from_secs(5);
        while !moved.iter().all(|folder| watched(&watcher).contains(folder)) {
            assert!(Instant::now() < deadline, "{:?}", watched(&watcher));
            std::thread::sleep(Duration::from_millis(10));
        }
        watcher.unwatch(2);
        assert_eq!(watched(&watcher), [below.clone(), below.join("new"), below.join("new/other"), only_below]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The folder below was watched through a symbolic link: the end of that watch leaves the folder to the one above.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_end_of_a_linked_watch_leaves_the_folder_to_the_one_above() {
        let dir = std::env::temp_dir().join(format!("files-walk-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (above, link) = (dir.join("above"), dir.join("link"));
        std::fs::create_dir_all(above.join("below")).unwrap();
        std::os::unix::fs::symlink(above.join("below"), &link).unwrap();
        let (sender, batches) = channel();
        let mut watcher = Watcher::new(move |batch| drop(sender.send(batch))).unwrap();
        watcher.watch(1, &link, true, &["never".to_owned()]).unwrap();
        watcher.watch(2, &above, true, &["never".to_owned()]).unwrap();
        watcher.unwatch(1);
        let written = above.join("below/a.txt");
        std::fs::write(&written, "").unwrap();
        let batch = batches.recv_timeout(Duration::from_secs(5));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(batch.is_ok_and(|batch| batch.iter().any(|change| change.path == written)));
    }

    /// parcelWatcher.ts `removeDuplicateRequests`: "path is ignored entirely", so it covers no watch below it.
    #[test]
    fn a_recursive_watch_that_excludes_everything_is_ignored() {
        let dir = std::env::temp_dir().join(format!("files-exclude-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("below")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &dir, true, &["**".to_owned()]).unwrap();
        watcher.watch(2, &dir.join("below"), true, &["never".to_owned()]).unwrap();
        let registered: Vec<PathBuf> = watcher.watches.lock().unwrap().values().filter(|watch| watch.registered).map(|watch| watch.root.clone()).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(registered, [dir.join("below")]);
    }

    /// The end of a watch starts those it covered, but not one that ends with it.
    #[test]
    fn watches_that_end_together_do_not_start_each_other() {
        let dir = std::env::temp_dir().join(format!("files-end-together-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("below")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let started = Arc::new(Mutex::new(Vec::new()));
        let seen = started.clone();
        *watcher.fs_events.lock().unwrap() = Box::new(StubBackend(move |op: &PathOp| {
            if let PathOp::Watch(path, _) = op {
                seen.lock().unwrap().push(path.clone());
            }
            Ok(())
        }));
        watcher.watch(1, &dir, true, &[]).unwrap();
        watcher.watch(2, &dir.join("below"), true, &[]).unwrap();
        watcher.queue_unwatch_all(vec![1, 2]);
        assert!(watcher.roots().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(*started.lock().unwrap(), [dir]);
    }

    /// The extension host's session asks `covers_flat` for each flat `$watch`, also while the window stops watching a
    /// large folder: it does not wait for notify.
    #[test]
    fn a_removal_does_not_hold_back_coverage_checks() {
        let dir = std::env::temp_dir().join(format!("files-removal-coverage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (kept, removed) = (dir.join("kept"), dir.join("removed"));
        std::fs::create_dir_all(kept.join(".git")).unwrap();
        std::fs::create_dir_all(&removed).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let (removing, reached) = channel();
        let (release, released) = channel::<()>();
        *watcher.fs_events.lock().unwrap() = Box::new(StubBackend(move |op: &PathOp| {
            if matches!(op, PathOp::Unwatch(_)) {
                removing.send(()).unwrap();
                let _ = released.recv();
            }
            Ok(())
        }));
        let excludes = vec!["**/.git/objects/**".to_owned()];
        watcher.watch(1, &kept, true, &excludes).unwrap();
        watcher.watch(2, &removed, true, &excludes).unwrap();
        let changes = FileChanges::default();
        let subscription = changes.subscribe(|_| {});
        changes.set_workspace_watcher(&watcher);
        watcher.queue_unwatch(2);
        reached.recv_timeout(Duration::from_secs(3)).unwrap();
        let (answer, answered) = channel();
        std::thread::spawn(move || answer.send(subscription.covers_flat(&kept.join(".git"))));
        let covered = answered.recv_timeout(Duration::from_secs(3));
        drop(release);
        assert_eq!(covered, Ok(true), "covers_flat waited for the removal");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_removed_watch_leaves_the_folders_of_the_others() {
        let dir = std::env::temp_dir().join(format!("files-removal-others-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let linked = dir.with_extension("linked");
        let _ = std::fs::remove_dir_all(&linked);
        for folder in [dir.join("a/b"), dir.join("c/d/build"), dir.join("c/gone"), linked.join("sub")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let excludes = vec!["**/build/**".to_owned()];
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let watched = |watcher: &Watcher| {
            let mut paths: Vec<PathBuf> = watcher.fs_events.lock().unwrap().watched_paths().unwrap().into_iter().map(|watched| watched.path).collect();
            paths.sort();
            paths
        };
        // The root watched flat by another request, one below it, and a recursive one with a folder of its own.
        watcher.watch(1, &dir, false, &[]).unwrap();
        watcher.watch(2, &dir, true, &excludes).unwrap();
        watcher.watch(3, &dir.join("a"), false, &[]).unwrap();
        watcher.watch(4, &dir.join("c/d"), true, &excludes).unwrap();
        let all = [dir.clone(), dir.join("a"), dir.join("a/b"), dir.join("c"), dir.join("c/d"), dir.join("c/gone")];
        assert_eq!(watched(&watcher), all);
        // A link below the recursive watch, which does not enter it.
        std::os::unix::fs::symlink(&linked, dir.join("link")).unwrap();
        watcher.watch(5, &dir.join("link"), true, &excludes).unwrap();
        assert_eq!(watched(&watcher), [&all[..], &[dir.join("link"), dir.join("link/sub")]].concat());
        watcher.unwatch(5);
        assert_eq!(watched(&watcher), all);
        std::fs::remove_dir(dir.join("c/gone")).unwrap();
        watcher.unwatch(2);
        assert_eq!(watched(&watcher), [dir.clone(), dir.join("a"), dir.join("c/d")]);
        watcher.unwatch(4);
        assert_eq!(watched(&watcher), [dir.clone(), dir.join("a")]);
        watcher.unwatch(3);
        // Below a folder the remaining watch excludes, whose own path no pattern matches.
        watcher.watch(6, &dir.join("c/d"), true, &["never".into()]).unwrap();
        watcher.watch(7, &dir, true, &["c".into()]).unwrap();
        watcher.unwatch(6);
        assert_eq!(watched(&watcher), [dir.clone(), dir.join("a"), dir.join("a/b")]);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&linked).unwrap();
    }

    /// A folder inotify's limit refused, and a walk it ended, go on once another recursive watch gives its slots back.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_removed_watch_gives_its_slots_to_the_folders_the_limit_refused() {
        let dir = std::env::temp_dir().join(format!("files-limit-slots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["a", "b/1", "b/2", "b/3", "c/1"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let watched: Arc<Mutex<std::collections::BTreeSet<PathBuf>>> = Arc::default();
        let (slots, mut free) = (watched.clone(), 4);
        *watcher.fs_events.lock().unwrap() = Box::new(StubBackend(move |op: &PathOp| {
            let mut slots = slots.lock().unwrap();
            match op {
                PathOp::Unwatch(path) => {
                    slots.remove(path);
                    free += 10;
                }
                PathOp::Watch(path, _) if !slots.contains(path) => {
                    if free == 0 {
                        return Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch));
                    }
                    free -= 1;
                    slots.insert(path.clone());
                }
                _ => {}
            }
            Ok(())
        }));
        for (id, folder) in [(1, "a"), (2, "b"), (3, "c")] {
            watcher.watch(id, &dir.join(folder), true, &["never".into()]).unwrap();
        }
        assert_eq!(watched.lock().unwrap().len(), 4, "the limit is reached in b");
        watcher.unwatch(1);
        assert_eq!(*watched.lock().unwrap(), ["b", "b/1", "b/2", "b/3", "c", "c/1"].map(|folder| dir.join(folder)).into());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// parcel's inotify backend lstats: a Wine prefix's `z:` leads to `/`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_created_below_a_recursive_watch_is_not_entered() {
        let dir = std::env::temp_dir().join(format!("files-created-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (root, elsewhere) = (dir.join("root"), dir.join("elsewhere"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(elsewhere.join("sub")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &root, true, &["never".into()]).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("link")).unwrap();
        // Its watch shows that the batch with the link has been handled.
        std::fs::create_dir(root.join("new")).unwrap();
        let watched = || watcher.fs_events.lock().unwrap().watched_paths().unwrap().into_iter().map(|watched| watched.path).collect::<std::collections::BTreeSet<_>>();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !watched().contains(&root.join("new")) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(watched(), [root.clone(), root.join("new")].into());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The window drops a watcher whose walk holds back a folder that leaves, and starts another (`Watcher::is_busy`).
    #[cfg(target_os = "linux")]
    #[test]
    fn the_walk_of_a_dropped_watcher_ends() {
        let dir = std::env::temp_dir().join(format!("files-dropped-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let (walking, reached) = channel();
        let (release, released) = channel::<()>();
        let below = dir.join("a");
        *watcher.fs_events.lock().unwrap() = Box::new(StubBackend(move |op: &PathOp| {
            walking.send(op.as_path().to_path_buf()).unwrap();
            if op.as_path() == below {
                let _ = released.recv();
            }
            Ok(())
        }));
        watcher.queue_watch(1, dir.clone(), true, vec!["never".into()]);
        let next = || reached.recv_timeout(Duration::from_secs(3));
        assert_eq!((next(), next()), (Ok(dir.clone()), Ok(dir.join("a"))));
        drop(watcher);
        drop(release);
        assert_eq!(next(), Err(RecvTimeoutError::Disconnected), "the walk went on");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `Registrar::unwatch` looks for the walks to go on with under both locks, once: a walk the limit ended while it
    /// gave slots back must be marked by the time notify is free.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_walk_the_limit_ends_is_marked_before_notify_is_free() {
        let dir = std::env::temp_dir().join(format!("files-limit-marked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let refused = dir.join("a");
        std::fs::create_dir_all(&refused).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let (walking, reached) = channel();
        let (release, released) = channel::<()>();
        let below = refused.clone();
        *watcher.fs_events.lock().unwrap() = Box::new(StubBackend(move |op: &PathOp| {
            if op.as_path() != below {
                return Ok(());
            }
            walking.send(()).unwrap();
            let _ = released.recv();
            Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch))
        }));
        let marked = |watcher: &Watcher| {
            reached.recv_timeout(Duration::from_secs(3)).unwrap();
            let watches = watcher.watches.lock().unwrap();
            release.send(()).unwrap();
            let _notify = watcher.fs_events.lock().unwrap();
            watches[&1].cut_short.swap(false, Ordering::Relaxed)
        };
        watcher.queue_watch(1, dir.clone(), true, vec!["never".into()]);
        assert!(marked(&watcher), "the first walk");
        std::thread::scope(|scope| {
            scope.spawn(|| watch_created_folder(&watcher.watches, &watcher.fs_events, &refused, &watcher.errors));
            assert!(marked(&watcher), "a created folder");
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The folders below another request's flat root are this watch's own.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_recursive_watch_enters_a_folder_another_request_watches_flat() {
        let dir = std::env::temp_dir().join(format!("files-walk-flat-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        watcher.watch(1, &dir.join("a"), false, &[]).unwrap();
        watcher.watch(2, &dir, true, &["never".into()]).unwrap();
        let mut watched: Vec<PathBuf> = watcher.fs_events.lock().unwrap().watched_paths().unwrap().into_iter().map(|watched| watched.path).collect();
        watched.sort();
        assert_eq!(watched, [dir.clone(), dir.join("a"), dir.join("a/b"), dir.join("a/b/c")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The extension host's session asks `covers_flat` for each flat `$watch` (git's `.git`), also while the window's
    /// watch walks the workspace: it does not wait for notify, which a large tree or a dead mount keeps busy.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_walk_does_not_hold_back_coverage_checks() {
        let dir = std::env::temp_dir().join(format!("files-walk-coverage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dot_git = dir.join(".git");
        std::fs::create_dir_all(&dot_git).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let (walking, reached) = channel();
        let (release, released) = channel::<()>();
        let root = dir.clone();
        *watcher.fs_events.lock().unwrap() = Box::new(StubBackend(move |op: &PathOp| {
            if !matches!(op, PathOp::Watch(path, _) if *path == root) {
                walking.send(()).unwrap();
                let _ = released.recv();
            }
            Ok(())
        }));
        let changes = FileChanges::default();
        let subscription = changes.subscribe(|_| {});
        watcher.queue_watch(1, dir.clone(), true, vec!["**/.git/objects/**".into()]);
        changes.set_workspace_watcher(&watcher);
        reached.recv_timeout(Duration::from_secs(3)).unwrap();
        let (answer, answered) = channel();
        std::thread::spawn(move || answer.send(subscription.covers_flat(&dot_git)));
        let covered = answered.recv_timeout(Duration::from_secs(3));
        drop(release);
        assert_eq!(covered, Ok(true), "covers_flat waited for the walk");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// parcelWatcher.ts `subscribe` skips a watcher that ENOSPC failed. The session then watches for itself, once an
    /// empty batch tells it so.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_watch_the_limit_cut_short_covers_nothing_until_it_starts_again() {
        let dir = std::env::temp_dir().join(format!("files-limit-coverage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (folder, created) = (dir.join("a"), dir.join("b"));
        let file = folder.join("a.txt");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&file, "").unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let refused = created.clone();
        *watcher.fs_events.lock().unwrap() = Box::new(StubBackend(move |op: &PathOp| if op.as_path() == refused { Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch)) } else { Ok(()) }));
        let changes = FileChanges::default();
        let (publish, published) = channel();
        let subscription = changes.subscribe(move |batch| publish.send(batch.to_vec()).unwrap());
        changes.set_workspace_watcher(&watcher);
        watcher.watch(1, &dir, true, &["never".into()]).unwrap();
        let covered = || (subscription.covers_flat(&folder), subscription.covers_file(&file));
        assert_eq!(covered(), (true, true));
        let _ = published.try_iter().count();

        std::fs::create_dir(&created).unwrap();
        let (sender, receiver) = channel();
        let (watches, on_changes, polled) = (&watcher.watches, &watcher.on_changes, watcher.registrar().polled());
        let told = std::thread::scope(|scope| {
            scope.spawn(move || deliver_batches(&receiver, watches, on_changes, &polled));
            sender.send(Change { path: created.clone(), kind: ChangeType::Added }).unwrap();
            let told = published.recv_timeout(Duration::from_secs(3));
            drop(sender);
            told
        });
        assert_eq!(told, Ok(vec![]), "the session was not told");
        assert_eq!(covered(), (false, false));

        {
            let mut watches = watcher.watches.lock().unwrap();
            // As `Handler::restart` does: no watch is covered by itself.
            watches.get_mut(&1).unwrap().registered = false;
            restart_watch(&mut watcher.fs_events.lock().unwrap(), &mut watches, 1, &watcher.errors, &watcher.recursive_roots);
        }
        assert_eq!(covered(), (true, true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_that_fails_leaves_the_rest_of_its_batch_watched() {
        let errors = Errors::default();
        let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let failing = |error: fn() -> notify::Error| {
            let backend: Backend = Box::new(StubBackend(move |op: &PathOp| if matches!(op, PathOp::Watch(path, _) if path == Path::new("/gone")) { Err(error()) } else { Ok(()) }));
            backend
        };
        let mut folders = paths(&["/a", "/gone", "/b"]);
        assert!(watch_flat(&mut failing(notify::Error::path_not_found), &mut folders, &errors));
        assert_eq!(folders, paths(&["/a", "/b"]));
        let limit = || notify::Error::new(notify::ErrorKind::MaxFilesWatch);
        assert!(!watch_flat(&mut failing(limit), &mut paths(&["/a", "/gone", "/b"]), &errors), "the limit stops the walk");
    }

    /// A watcher dropped while its queue waits on a walk runs none of the requests after that walk.
    #[test]
    fn a_dropped_watcher_drops_its_queued_watches() {
        let dir = std::env::temp_dir().join(format!("files-queue-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let mut watcher = Watcher::new(|_| {}).unwrap();
        let watches = watcher.watches.clone();
        let walk = watches.lock().unwrap();
        watcher.queue_watch(1, dir.clone(), true, Vec::new());
        watcher.queue_watch(2, dir.join("sub"), true, Vec::new());
        drop(watcher);
        drop(walk);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Arc::strong_count(&watches) > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(Arc::strong_count(&watches), 1, "the queue thread ended with the watcher");
        assert!(!watches.lock().unwrap().contains_key(&2));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
