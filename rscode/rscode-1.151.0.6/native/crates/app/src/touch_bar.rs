//! AppKit's Touch Bar finder aborts the app (rscode#337, rscode#616, rscode#622).
//!
//! AppKit finds the Touch Bar to show by walking the responder chain and observing `nextResponder` of each view
//! on it through KVO (`_NSTouchBarFinderObservation`). It runs on every Mac, with or without a Touch Bar. When
//! GPUI reparents or releases a view of that chain (the native surface containers of gpui-fast's composition, on
//! folder open, window close and quit), the finder's later `-[_NSTouchBarFinderObservation invalidate]` removes an
//! observation the view no longer holds. KVO raises `NSRangeException` ("Cannot remove an observer ... because it
//! is not registered as an observer") in a display cycle flush, and nothing catches it.
//!
//! The two `-[NSObject removeObserver:forKeyPath:…]` methods are replaced once, at startup: a removal by a finder
//! observation that raises `NSRangeException` becomes the no-op it was meant to be. Every other observer, and
//! every other exception, keeps AppKit's behavior. port/notes.md "AppKit Touch Bar finder" has the choice.

use std::ffi::c_void;
use std::sync::{Once, OnceLock};

use objc2::exception::Exception;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, NSObject, Sel};
use objc2::{ClassType, msg_send, sel};
use objc2_foundation::NSString;

type RemoveObserver = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject);
type RemoveObserverContext = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject, *mut c_void);

static FINDER: OnceLock<&'static AnyClass> = OnceLock::new();
static REMOVE_OBSERVER: OnceLock<RemoveObserver> = OnceLock::new();
static REMOVE_OBSERVER_CONTEXT: OnceLock<RemoveObserverContext> = OnceLock::new();

/// Installs the replacements once; call it before the first window opens. A no-op where AppKit has no finder.
pub(crate) fn ignore_stale_finder_observations() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let Some(finder) = AnyClass::get(c"_NSTouchBarFinderObservation") else {
            return;
        };
        let class = NSObject::class();
        let (Some(plain), Some(context)) = (class.instance_method(sel!(removeObserver:forKeyPath:)), class.instance_method(sel!(removeObserver:forKeyPath:context:))) else {
            return;
        };
        FINDER.get_or_init(|| finder);
        // SAFETY: `- (void)removeObserver:(NSObject *)observer forKeyPath:(NSString *)keyPath` is `v@:@@`, the
        // signature `RemoveObserver` spells; the original is stored before the replacement can run.
        unsafe {
            REMOVE_OBSERVER.get_or_init(|| std::mem::transmute::<Imp, RemoveObserver>(plain.implementation()));
            plain.set_implementation(std::mem::transmute::<RemoveObserver, Imp>(remove_observer));
        }
        // SAFETY: `- (void)removeObserver:(NSObject *)observer forKeyPath:(NSString *)keyPath context:(void *)context`
        // is `v@:@@^v`, the signature `RemoveObserverContext` spells; the original is stored before the replacement runs.
        unsafe {
            REMOVE_OBSERVER_CONTEXT.get_or_init(|| std::mem::transmute::<Imp, RemoveObserverContext>(context.implementation()));
            context.set_implementation(std::mem::transmute::<RemoveObserverContext, Imp>(remove_observer_context));
        }
    });
}

unsafe extern "C-unwind" fn remove_observer(this: *mut AnyObject, cmd: Sel, observer: *mut AnyObject, key_path: *mut AnyObject) {
    let original = *REMOVE_OBSERVER.get().expect("stored before the replacement");
    // SAFETY: the original implementation of this method, given the caller's arguments unchanged.
    let call = move || unsafe { original(this, cmd, observer, key_path) };
    forward(observer, call);
}

unsafe extern "C-unwind" fn remove_observer_context(this: *mut AnyObject, cmd: Sel, observer: *mut AnyObject, key_path: *mut AnyObject, context: *mut c_void) {
    let original = *REMOVE_OBSERVER_CONTEXT.get().expect("stored before the replacement");
    // SAFETY: the original implementation of this method, given the caller's arguments unchanged.
    let call = move || unsafe { original(this, cmd, observer, key_path, context) };
    forward(observer, call);
}

/// Runs `call`, the original removal, and swallows only a finder observation's `NSRangeException`.
fn forward(observer: *mut AnyObject, call: impl FnOnce()) {
    let finder = *FINDER.get().expect("stored before the replacement");
    // SAFETY: KVO's caller passes a live observer or nil; `isKindOfClass:` is an NSObject method every observer has.
    let from_finder = unsafe { observer.as_ref() }.is_some_and(|observer| unsafe { msg_send![observer, isKindOfClass: finder] });
    if !from_finder {
        return call();
    }
    // A Rust panic cannot start in `call`: it is one Objective-C message.
    match objc2::exception::catch(std::panic::AssertUnwindSafe(call)) {
        Ok(()) | Err(None) => {}
        Err(Some(exception)) if is_range_exception(&exception) => {}
        Err(Some(exception)) => objc2::exception::throw(exception),
    }
}

fn is_range_exception(exception: &Exception) -> bool {
    let is_ns_exception = AnyClass::get(c"NSException").is_some_and(|class| {
        // SAFETY: a caught exception is an Objective-C object, and every NSObject answers `isKindOfClass:`.
        unsafe { msg_send![exception, isKindOfClass: class] }
    });
    if !is_ns_exception {
        return false;
    }
    // SAFETY: the object is an NSException, whose `name` is an NSString.
    let name: Option<Retained<NSString>> = unsafe { msg_send![exception, name] };
    name.is_some_and(|name| name.to_string() == "NSRangeException")
}

#[cfg(test)]
mod tests {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, NSObject};
    use objc2::msg_send;
    use objc2_foundation::NSString;

    use super::ignore_stale_finder_observations;

    fn remove(observed: &NSObject, observer: &AnyObject, context: bool) -> Result<(), ()> {
        let key_path = NSString::from_str("nextResponder");
        objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
            if context {
                // SAFETY: both objects are alive; a null context matches any registration.
                unsafe { msg_send![observed, removeObserver: observer, forKeyPath: &*key_path, context: std::ptr::null_mut::<std::ffi::c_void>()] }
            } else {
                // SAFETY: both objects are alive.
                unsafe { msg_send![observed, removeObserver: observer, forKeyPath: &*key_path] }
            }
        }))
        .map_err(|_| ())
    }

    /// The abort of rscode#337: a finder observation removes an observation the view does not hold. Each
    /// `removeObserver:` method is the one `-[_NSTouchBarFinderObservation invalidate]` calls on some macOS.
    #[test]
    fn a_touch_bar_finder_removing_a_missing_observation_does_not_raise() {
        ignore_stale_finder_observations();
        let finder = AnyClass::get(c"_NSTouchBarFinderObservation").expect("AppKit's Touch Bar finder");
        // SAFETY: `alloc` and `init` of an NSObject subclass with no required initializer arguments.
        let observer: Retained<AnyObject> = unsafe { msg_send![finder, new] };
        let observed = NSObject::new();
        assert_eq!(remove(&observed, &observer, true), Ok(()));
        assert_eq!(remove(&observed, &observer, false), Ok(()));
        // KVO's registration lock is free after the caught exception: another thread can still register and remove.
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (observer, observed) = (NSObject::new(), NSObject::new());
            observe(&observed, &observer);
            done.send(remove(&observed, &observer, false)).expect("the test waits");
        });
        assert_eq!(finished.recv_timeout(std::time::Duration::from_secs(10)), Ok(Ok(())));
    }

    fn observe(observed: &NSObject, observer: &NSObject) {
        let key_path = NSString::from_str("nextResponder");
        // SAFETY: both objects are alive; each test removes the observation before either is dropped.
        let _: () = unsafe { msg_send![observed, addObserver: observer, forKeyPath: &*key_path, options: 0usize, context: std::ptr::null_mut::<std::ffi::c_void>()] };
    }

    /// Any other observer keeps KVO's exception, so the port's own KVO mistakes still surface.
    #[test]
    fn another_observer_removing_a_missing_observation_still_raises() {
        ignore_stale_finder_observations();
        let observer = NSObject::new();
        let observed = NSObject::new();
        assert_eq!(remove(&observed, &observer, true), Err(()));
        assert_eq!(remove(&observed, &observer, false), Err(()));
    }

    /// A removal that KVO accepts still removes: adding the observation again and removing it twice raises the
    /// second time, which it would not if the first removal had been skipped.
    #[test]
    fn a_registered_observation_is_still_removed() {
        ignore_stale_finder_observations();
        let observer = NSObject::new();
        let observed = NSObject::new();
        observe(&observed, &observer);
        assert_eq!(remove(&observed, &observer, false), Ok(()));
        assert_eq!(remove(&observed, &observer, false), Err(()));
    }
}
