//! workbench/api/test/browser/extensionLocks.test.ts, for local extension hosts.

use super::*;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use exthost::session::ForwardedRequest;
use gpui::{TestAppContext, VisualTestContext};

fn acquire(locks: &mut ExtensionLocks, call: &str, id: &str, cx: &mut App) -> oneshot::Receiver<Result<Value, Value>> {
    let Outcome::Pending(pending) = locks.acquire(call, id, cx) else { panic!("expected {call} to wait") };
    pending
}

#[gpui::test]
fn two_hosts_and_calls_in_one_host_queue_in_the_order_they_asked(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let (mut a, mut b) = (ExtensionLocks::default(), ExtensionLocks::default());
        assert!(matches!(a.acquire("1", "pub.Ext", cx), Outcome::Ready(Ok(_))));
        let mut second = acquire(&mut b, "1", "pub.ext", cx);
        let mut third = acquire(&mut a, "2", "pub.ext", cx);
        assert!(matches!(a.acquire("3", "pub.other", cx), Outcome::Ready(Ok(_))));
        assert_eq!(second.try_recv(), Ok(None));
        a.release("1", cx);
        assert_eq!(second.try_recv(), Ok(Some(Ok(Value::Null))));
        assert_eq!(third.try_recv(), Ok(None));
        b.release("1", cx);
        assert_eq!(third.try_recv(), Ok(Some(Ok(Value::Null))));
        a.dispose(cx);
        assert!(cx.global::<ExtensionLockQueue>().queues.is_empty());
    });
}

#[gpui::test]
fn host_exit_gives_back_the_lock_and_cancels_its_waiters(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let (mut a, mut b) = (ExtensionLocks::default(), ExtensionLocks::default());
        assert!(matches!(a.acquire("held", "ext", cx), Outcome::Ready(Ok(_))));
        let mut released = acquire(&mut b, "released", "ext", cx);
        b.release("released", cx);
        assert_eq!(released.try_recv(), Ok(Some(Err(canceled()))));
        let mut waiting = acquire(&mut a, "waiting", "ext", cx);
        let mut other = acquire(&mut b, "other", "ext", cx);
        a.dispose(cx);
        assert_eq!(waiting.try_recv(), Ok(Some(Err(canceled()))));
        assert_eq!(other.try_recv(), Ok(Some(Ok(Value::Null))));
        b.dispose(cx);
    });
}

fn window(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut VisualTestContext, std::sync::mpsc::Receiver<crate::host_sync::HostMessage>) {
    let root = std::path::PathBuf::from(env!("VSCODE_SRC"));
    let theme = load_theme(&[exthost::scan::scan_extension(&root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, root, None, Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    (workbench, cx, receiver)
}

fn request(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, method: &str, call: &str) -> Outcome {
    let request = ForwardedRequest { req: 1, proxy: "MainThreadExtensionService", method: method.into(), args: vec![json!(call), json!("ext")] };
    workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(request, window, cx))
}

#[gpui::test]
fn restart_drains_once_keeps_the_holder_and_rejects_all_other_calls(cx: &mut TestAppContext) {
    let (workbench, cx, host) = window(cx);
    assert!(matches!(request(&workbench, cx, "$acquireExtensionLock", "held"), Outcome::Ready(Ok(_))));
    let Outcome::Pending(mut waiting) = request(&workbench, cx, "$acquireExtensionLock", "waiting") else { panic!() };
    let stopped = workbench.update_in(cx, |workbench, window, cx| workbench.stop_extension_hosts("restart", window, cx));
    cx.run_until_parked();
    let drain = host.try_iter().find(|msg| msg.method == "$drainExtensionLocks").unwrap();
    assert_eq!(waiting.try_recv(), Ok(Some(Err(canceled()))));
    assert!(matches!(request(&workbench, cx, "$acquireExtensionLock", "late"), Outcome::Ready(Err(err)) if err == canceled()));
    let mut other = ExtensionLocks::default();
    let mut next = cx.update(|_, cx| acquire(&mut other, "next", "ext", cx));
    assert_eq!(next.try_recv(), Ok(None));
    drop(request(&workbench, cx, "$releaseExtensionLock", "held"));
    assert_eq!(next.try_recv(), Ok(Some(Ok(Value::Null))));
    assert!(!host.try_iter().any(|msg| msg.method == "stopExtensionHost"));
    drain.reply.unwrap().send(Ok(Value::Null)).unwrap();
    cx.run_until_parked();
    assert_eq!(stopped.now_or_never(), Some(true));
    assert!(host.try_iter().any(|msg| msg.method == "stopExtensionHost"));
    cx.update(|_, cx| other.dispose(cx));
}

#[gpui::test]
fn draining_twice_does_not_wait_twice_for_a_host_that_does_not_answer(cx: &mut TestAppContext) {
    let (workbench, cx, host) = window(cx);
    drop(request(&workbench, cx, "$acquireExtensionLock", "held"));
    let drain = workbench.update(cx, |workbench, cx| workbench.drain_extension_locks(cx));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(4999));
    assert!(drain.clone().now_or_never().is_none());
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert!(drain.now_or_never().is_some());
    let again = workbench.update(cx, |workbench, cx| workbench.drain_extension_locks(cx));
    assert!(again.now_or_never().is_some());
    assert_eq!(host.try_iter().filter(|msg| msg.method == "$drainExtensionLocks").count(), 1);
}

#[gpui::test]
fn a_host_holding_no_lock_is_not_asked_to_drain_and_gets_nothing_more(cx: &mut TestAppContext) {
    let (workbench, cx, host) = window(cx);
    let mut other = ExtensionLocks::default();
    cx.update(|_, cx| drop(other.acquire("held", "ext", cx)));
    let Outcome::Pending(mut waiting) = request(&workbench, cx, "$acquireExtensionLock", "waiting") else { panic!() };
    let drained = workbench.update(cx, |workbench, cx| workbench.drain_extension_locks(cx));
    assert!(drained.now_or_never().is_some());
    assert_eq!(waiting.try_recv(), Ok(Some(Err(canceled()))));
    assert!(matches!(request(&workbench, cx, "$acquireExtensionLock", "late"), Outcome::Ready(Err(err)) if err == canceled()));
    assert!(!host.try_iter().any(|msg| msg.method == "$drainExtensionLocks"));
    cx.update(|_, cx| other.dispose(cx));
}

#[gpui::test]
fn shutdown_waits_for_the_host_and_a_crash_releases_the_lock(cx: &mut TestAppContext) {
    let (workbench, cx, host) = window(cx);
    let start = workbench.update(cx, |workbench, cx| workbench.extension_host_started(cx));
    drop(request(&workbench, cx, "$acquireExtensionLock", "held"));
    let mut other = ExtensionLocks::default();
    let mut waiting = cx.update(|_, cx| acquire(&mut other, "waiting", "ext", cx));
    let (closed, mut done) = oneshot::channel();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.shutdown(crate::workbench::lifecycle::ShutdownReason::Close, window, cx, move |_, _, _| closed.send(()).unwrap());
    });
    cx.run_until_parked();
    let drain = host.try_iter().find(|msg| msg.method == "$drainExtensionLocks").unwrap();
    assert_eq!(done.try_recv(), Ok(None));
    assert_eq!(waiting.try_recv(), Ok(None));
    workbench.update_in(cx, |workbench, window, cx| workbench.extension_host_exited(start, window, cx));
    drop(drain); // The dead session drops its outstanding replies.
    cx.run_until_parked();
    assert_eq!(waiting.try_recv(), Ok(Some(Ok(Value::Null))));
    assert_eq!(done.try_recv(), Ok(Some(())));
    cx.update(|_, cx| other.dispose(cx));
}
